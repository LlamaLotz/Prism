/**
 * Draws the 3D graph's note spheres, glow halos and link tubes in a few calls.
 * The library's own objects stay in the scene for layout, picking and the
 * visual state; only their materials are hidden, and the batches copy them.
 */
import * as THREE from 'three';

interface Batch {
  mesh: THREE.InstancedMesh;
  /** The material whose look the batch copies. */
  source: THREE.Material;
  items: THREE.Mesh[];
}

const HALO_VERTEX = /* glsl */ `
attribute vec3 aCentre;
attribute float aSize;
attribute vec4 aColour;
varying vec2 vUv;
varying vec4 vColour;
void main() {
  vUv = uv;
  vColour = aColour;
  vec4 view = viewMatrix * vec4(aCentre, 1.0);
  view.xy += position.xy * aSize;
  gl_Position = projectionMatrix * view;
}
`;

const HALO_FRAGMENT = /* glsl */ `
uniform sampler2D map;
varying vec2 vUv;
varying vec4 vColour;
void main() {
  vec4 glow = texture2D(map, vUv);
  gl_FragColor = vec4(vColour.rgb * glow.rgb, vColour.a * glow.a);
  #include <tonemapping_fragment>
  #include <colorspace_fragment>
}
`;

/** Everything about a node material that shows. */
const lookOf = (material: any): string =>
  `${material.type}|${material.color.getHex()}|${material.emissive?.getHex()}|${material.emissiveIntensity}|${material.opacity}|${material.transparent}`;

/** A node this small on the graph's scale looks the same with a third of the triangles. */
const SMALL_NODE_RADIUS = 5;

export class GraphBatch {
  readonly group = new THREE.Group();
  private readonly smallSphere = new THREE.SphereGeometry(1, 16, 12);
  private batches = new Map<string, Batch>();
  private halos: THREE.Mesh<THREE.InstancedBufferGeometry, THREE.ShaderMaterial> | null = null;
  private haloRoom = 0;

  constructor() {
    this.group.name = 'graph-batch';
    this.group.matrixAutoUpdate = false;
  }

  /**
   * Call with up to date world matrices. Takes the visible objects under `root`
   * marked `userData.batch` ('node' or 'halo') and the library's link tubes.
   */
  sync(root: THREE.Object3D): void {
    for (const batch of this.batches.values()) batch.items.length = 0;
    const halos: THREE.Sprite[] = [];
    root.traverseVisible((object: any) => {
      // Node materials are one per node, so they are grouped by what they show;
      // link materials are already shared by the library.
      if (object.userData.batch === 'node') {
        const small = object.scale.x < SMALL_NODE_RADIUS;
        this.add(`n|${small}|${lookOf(object.material)}`, object, small ? this.smallSphere : object.geometry);
      }
      else if (object.userData.batch === 'halo') halos.push(object);
      else if (object.__graphObjType === 'link' && object.isMesh) {
        this.add(`l|${object.geometry.uuid}|${object.material.uuid}`, object, object.geometry);
      }
    });
    for (const [key, batch] of this.batches) {
      if (!batch.items.length) {
        this.drop(key, batch);
        continue;
      }
      const material = batch.mesh.material as THREE.Material;
      material.copy(batch.source);
      material.visible = true;
      batch.items.forEach((item, i) => {
        batch.mesh.setMatrixAt(i, item.matrixWorld);
        (item.material as THREE.Material).visible = false;
      });
      batch.mesh.count = batch.items.length;
      batch.mesh.instanceMatrix.needsUpdate = true;
    }
    this.syncHalos(halos);
  }

  private add(key: string, item: THREE.Mesh, geometry: THREE.BufferGeometry): void {
    let batch = this.batches.get(key);
    const needed = batch ? batch.items.length + 1 : 1;
    if (!batch || needed > batch.mesh.instanceMatrix.count) {
      const material = (item.material as THREE.Material).clone();
      const room = batch ? needed * 2 : 16;
      const mesh = new THREE.InstancedMesh(geometry, material, room);
      // Instances are anywhere in the graph, and picking stays with the originals.
      mesh.frustumCulled = false;
      mesh.raycast = () => {};
      mesh.renderOrder = item.renderOrder;
      mesh.matrixAutoUpdate = false;
      this.group.add(mesh);
      const items = batch ? batch.items : [];
      if (batch) this.release(batch.mesh);
      batch = { mesh, source: item.material as THREE.Material, items };
      this.batches.set(key, batch);
    }
    // A node built again has a new geometry or material with the same look.
    if (!batch.items.length) {
      batch.source = item.material as THREE.Material;
      batch.mesh.geometry = geometry;
    }
    batch.items.push(item);
  }

  private syncHalos(halos: THREE.Sprite[]): void {
    const shown = halos.filter((halo) => {
      // Sprites stay pickable; only their material stops drawing.
      halo.material.visible = false;
      return halo.material.opacity > 0;
    });
    if (!shown.length) {
      if (this.halos) this.halos.geometry.instanceCount = 0;
      return;
    }
    if (!this.halos || shown.length > this.haloRoom) this.createHalos(shown.length * 2, shown[0]);
    const { geometry, material } = this.halos!;
    material.uniforms.map.value = shown[0].material.map;
    const centre = geometry.getAttribute('aCentre') as THREE.InstancedBufferAttribute;
    const size = geometry.getAttribute('aSize') as THREE.InstancedBufferAttribute;
    const colour = geometry.getAttribute('aColour') as THREE.InstancedBufferAttribute;
    shown.forEach((halo, i) => {
      const world = halo.matrixWorld.elements;
      centre.setXYZ(i, world[12], world[13], world[14]);
      size.setX(i, Math.hypot(world[0], world[1], world[2]));
      const { color, opacity } = halo.material;
      colour.setXYZW(i, color.r, color.g, color.b, opacity);
    });
    centre.needsUpdate = size.needsUpdate = colour.needsUpdate = true;
    geometry.instanceCount = shown.length;
  }

  private createHalos(room: number, like: THREE.Sprite): void {
    this.disposeHalos();
    const plane = new THREE.PlaneGeometry(1, 1);
    const geometry = new THREE.InstancedBufferGeometry();
    geometry.index = plane.index;
    geometry.setAttribute('position', plane.getAttribute('position'));
    geometry.setAttribute('uv', plane.getAttribute('uv'));
    const attribute = (size: number) => new THREE.InstancedBufferAttribute(new Float32Array(room * size), size);
    geometry.setAttribute('aCentre', attribute(3));
    geometry.setAttribute('aSize', attribute(1));
    geometry.setAttribute('aColour', attribute(4));
    const material = new THREE.ShaderMaterial({
      uniforms: { map: { value: like.material.map } },
      vertexShader: HALO_VERTEX,
      fragmentShader: HALO_FRAGMENT,
      transparent: true,
      depthWrite: false,
      blending: THREE.AdditiveBlending,
    });
    this.halos = new THREE.Mesh(geometry, material);
    this.halos.frustumCulled = false;
    this.halos.raycast = () => {};
    // Under the labels, as one object cannot be depth sorted among them.
    this.halos.renderOrder = -1;
    this.haloRoom = room;
    this.group.add(this.halos);
  }

  private release(mesh: THREE.InstancedMesh): void {
    this.group.remove(mesh);
    (mesh.material as THREE.Material).dispose();
    mesh.dispose();
  }

  private drop(key: string, batch: Batch): void {
    this.release(batch.mesh);
    this.batches.delete(key);
  }

  private disposeHalos(): void {
    if (!this.halos) return;
    this.group.remove(this.halos);
    this.halos.geometry.dispose();
    this.halos.material.dispose();
    this.halos = null;
  }

  dispose(): void {
    for (const [key, batch] of this.batches) this.drop(key, batch);
    this.disposeHalos();
    this.smallSphere.dispose();
  }
}
