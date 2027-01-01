/**
 * The graph backdrop inside a three.js scene: the scene module's lighting as a
 * full-view texture and its particles as one point cloud, both drawn before the
 * graph. No second context and no extra pass.
 *
 * Colours are composed in the shader the way the 2D canvas composes them, and
 * undone for the tone mapping of a later pass, so 2D and 3D match.
 */
import * as THREE from 'three';
import {
  createParticles,
  drawParticles,
  paintLight,
  type BackdropLook,
  type Particles,
} from '../backdrop/scenes';
import { BACKDROP_SEED } from './backdropSeed';

const REPAINT_DELAY_MS = 150;
/** Particles stay just under the lowest bloom threshold in dark mode. */
const BLOOM_LIMIT = 0.22;

const FINISH = /* glsl */ `
uniform float uInverse;
uniform float uExposure;
uniform float uLimit;

// The reverse of three's ACESFilmicToneMapping, for a pass that applies it later.
vec3 beforeToneMapping(vec3 colour) {
  const mat3 inputMat = mat3(
    vec3(0.59719, 0.07600, 0.02840), vec3(0.35458, 0.90834, 0.13383), vec3(0.04823, 0.01566, 0.83777));
  const mat3 outputMat = mat3(
    vec3(1.60475, -0.10208, -0.00327), vec3(-0.53108, 1.10813, -0.07276), vec3(-0.07367, -0.00605, 1.07602));
  vec3 c = clamp(inverse(outputMat) * colour, 0.0, 1.0);
  vec3 a = 1.0 - 0.983729 * c;
  vec3 b = 0.0245786 - 0.4329510 * c;
  vec3 d = -0.000090537 - 0.238081 * c;
  vec3 v = (-b + sqrt(max(b * b - 4.0 * a * d, 0.0))) / (2.0 * a);
  return inverse(inputMat) * v * 0.6 / uExposure;
}

vec3 finish(vec3 srgb, float limit) {
  vec3 colour = mix(srgb / 12.92, pow((srgb + 0.055) / 1.055, vec3(2.4)), step(0.04045, srgb));
  // Black stays exactly black.
  if (uInverse > 0.5 && dot(srgb, srgb) > 0.0) colour = beforeToneMapping(colour);
  float bright = dot(colour, vec3(0.2126, 0.7152, 0.0722));
  if (bright > limit) colour *= limit / bright;
  return colour;
}
`;

// Particles blend over one another, and the buffer may blend in linear light
// where the 2D canvas blends sRGB. The alpha is chosen so that a particle over
// the bare light lands on the 2D colour.
const OVER_LIGHT = /* glsl */ `
vec4 overLight(vec3 under, vec3 top, float alpha) {
  vec3 u = linearToOutputTexel(vec4(finish(under, 100.0), 1.0)).rgb;
  float limit = max(uLimit, dot(finish(under, 100.0), vec3(0.2126, 0.7152, 0.0722)));
  vec3 t = linearToOutputTexel(vec4(finish(top, limit), 1.0)).rgb;
  vec3 both = linearToOutputTexel(vec4(finish(mix(under, top, alpha), limit), 1.0)).rgb;
  vec3 span = t - u;
  float length2 = dot(span, span);
  float blend = length2 > 0.0004 ? clamp(dot(both - u, span) / length2, 0.0, 1.0) : alpha;
  return vec4(t, blend);
}
`;

// In daylight the beams are softened where they would cross the middle.
const UNDER = /* glsl */ `
uniform float uCalm;
uniform vec3 uGround;
vec3 lightAt(vec2 uv) {
  vec2 from = (uv - 0.5) * vec2(uCss.x / uCss.y, 1.0);
  float middle = 1.0 - smoothstep(0.2, 0.55, length(from));
  return mix(texture2D(uLight, uv).rgb, uGround, uCalm * middle);
}
`;

const LIGHT_VERTEX = /* glsl */ `
varying vec2 vUv;
void main() {
  vUv = position.xy * 0.5 + 0.5;
  gl_Position = vec4(position.xy, 0.0, 1.0);
}
`;

const LIGHT_FRAGMENT = /* glsl */ `
uniform sampler2D uLight;
uniform vec2 uCss;
varying vec2 vUv;
${FINISH}
${UNDER}
void main() {
  gl_FragColor = vec4(finish(lightAt(vUv), 100.0), 1.0);
  #include <colorspace_fragment>
}
`;

// position: x and y in CSS pixels from the top left, z = diameter.
const DOT_VERTEX = /* glsl */ `
attribute vec4 aColour;
uniform vec2 uCss;
uniform float uRatio;
varying vec4 vColour;
varying vec2 vCentre;
varying float vSize;
varying float vSquare;
void main() {
  vColour = aColour;
  vCentre = vec2(position.x / uCss.x, 1.0 - position.y / uCss.y);
  // A negative size is a hard square.
  vSquare = step(position.z, 0.0);
  float size = abs(position.z) * uRatio;
  float drawn = max(size, 1.5);
  vColour.a *= mix(size / drawn, (size * size) / (drawn * drawn), vSquare);
  vSize = drawn / uRatio;
  gl_PointSize = drawn;
  gl_Position = vec4(vCentre * 2.0 - 1.0, 0.0, 1.0);
}
`;

const DOT_FRAGMENT = /* glsl */ `
uniform sampler2D uLight;
uniform vec2 uCss;
varying vec4 vColour;
varying vec2 vCentre;
varying float vSize;
varying float vSquare;
${FINISH}
${OVER_LIGHT}
${UNDER}
void main() {
  vec2 offset = gl_PointCoord - 0.5;
  float r = length(offset) * 2.0;
  // The scene module's soft dot: 1, 0.92 at 0.42, 0.25 at 0.7, 0 at the rim.
  float profile = r < 0.42 ? mix(1.0, 0.92, r / 0.42)
    : r < 0.7 ? mix(0.92, 0.25, (r - 0.42) / 0.28)
    : mix(0.25, 0.0, clamp((r - 0.7) / 0.3, 0.0, 1.0));
  float alpha = vColour.a * mix(profile, 1.0, vSquare);
  if (alpha < 0.004) discard;
  vec2 under = vCentre + offset * vec2(1.0, -1.0) * vSize / uCss;
  gl_FragColor = overLight(lightAt(under), vColour.rgb, alpha);
}
`;

// Haze is far wider than a point may be, so the cloud scene uses one quad mesh.
const HAZE_VERTEX = /* glsl */ `
attribute vec4 aColour;
uniform vec2 uCss;
varying vec2 vUv;
varying vec2 vScreen;
varying float vAlpha;
void main() {
  vUv = uv;
  vAlpha = aColour.a;
  vScreen = vec2(position.x / uCss.x, 1.0 - position.y / uCss.y);
  gl_Position = vec4(vScreen * 2.0 - 1.0, 0.0, 1.0);
}
`;

const HAZE_FRAGMENT = /* glsl */ `
uniform sampler2D uLight;
uniform sampler2D uHaze;
varying vec2 vUv;
varying vec2 vScreen;
varying float vAlpha;
uniform vec2 uCss;
${FINISH}
${OVER_LIGHT}
${UNDER}
void main() {
  vec4 haze = texture2D(uHaze, vUv);
  float alpha = haze.a * vAlpha;
  if (alpha < 0.002) discard;
  gl_FragColor = overLight(lightAt(vScreen), haze.rgb, alpha);
}
`;

const HAZE_ROWS = 3;

const canvasTexture = (canvas: HTMLCanvasElement) => {
  const texture = new THREE.CanvasTexture(canvas);
  // Sampled as the sRGB numbers themselves; the shader converts.
  texture.colorSpace = THREE.NoColorSpace;
  texture.minFilter = THREE.LinearFilter;
  texture.generateMipmaps = false;
  return texture;
};

export class GraphBackdrop3D {
  readonly group = new THREE.Group();
  private look: BackdropLook | null = null;
  private width = 0;
  private height = 0;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private light: THREE.CanvasTexture | null = null;
  private particles: Particles | null = null;
  private cloud: THREE.Points | THREE.Mesh | null = null;
  private quad: THREE.Mesh | null = null;
  private hazeCanvas: HTMLCanvasElement | null = null;
  private hazeTexture: THREE.CanvasTexture | null = null;
  private hazeRows = new Map<CanvasImageSource, number>();
  private colours = new Map<CanvasImageSource, [number, number, number]>();
  /** Which particle each drawing call is for. */
  private order: number[] = [];
  private homeYaw: number | null = null;
  private homePitch = 0;
  private readonly direction = new THREE.Vector3();
  private readonly uniforms = {
    uLight: { value: null as THREE.Texture | null },
    uHaze: { value: null as THREE.Texture | null },
    uCss: { value: new THREE.Vector2(1, 1) },
    uRatio: { value: 1 },
    uInverse: { value: 0 },
    uExposure: { value: 1 },
    uLimit: { value: 100 },
    uCalm: { value: 0 },
    uGround: { value: new THREE.Vector3() },
  };

  /** `onChange`: a delayed repaint is ready and wants a frame. */
  constructor(private readonly onChange: () => void, private readonly calmMiddle = false) {
    this.group.name = 'graph-backdrop';
  }

  get active(): boolean {
    return this.look !== null;
  }

  setLook(look: BackdropLook | null): void {
    const same = look && this.look
      && look.scene === this.look.scene && look.dark === this.look.dark
      && look.pureBlack === this.look.pureBlack && look.accent === this.look.accent;
    if (same || (!look && !this.look)) return;
    const scene = this.look?.scene;
    this.look = look;
    if (!look) {
      this.clear();
      return;
    }
    if (scene !== look.scene) {
      this.disposeObject(this.cloud);
      this.cloud = null;
      this.particles = createParticles(look.scene, BACKDROP_SEED);
      // Stars are drawn one colour at a time, everything else in order.
      const { tone } = this.particles;
      this.order = Array.from(tone.keys());
      if (look.scene === 'stars') this.order.sort((a, b) => tone[a] - tone[b]);
    }
    this.colours.clear();
    this.hazeRows.clear();
    this.uniforms.uCalm.value = this.calmMiddle && !look.dark && look.scene === 'prism' ? 0.7 : 0;
    // The shaded wall the beams fall on.
    this.uniforms.uGround.value.set(206 / 255, 211 / 255, 220 / 255);
    this.paint();
  }

  /** CSS pixels of the view. */
  setSize(width: number, height: number): void {
    const w = Math.round(width);
    const h = Math.round(height);
    if (w === this.width && h === this.height) return;
    this.width = w;
    this.height = h;
    if (!this.look) return;
    clearTimeout(this.timer);
    if (this.light) this.timer = setTimeout(() => this.paint(), REPAINT_DELAY_MS);
    else this.paint();
  }

  private paint(): void {
    const { look, width, height } = this;
    clearTimeout(this.timer);
    if (!look || width < 2 || height < 2) return;
    const canvas = document.createElement('canvas');
    canvas.width = width;
    canvas.height = height;
    const context = canvas.getContext('2d');
    if (!context) return;
    paintLight(context, width, height, look, { bodies: false });
    this.light?.dispose();
    this.light = canvasTexture(canvas);
    this.uniforms.uLight.value = this.light;
    this.uniforms.uCss.value.set(width, height);
    if (!this.quad) {
      const geometry = new THREE.BufferGeometry();
      geometry.setAttribute('position', new THREE.BufferAttribute(
        new Float32Array([-1, -1, 0, 3, -1, 0, -1, 3, 0]), 3));
      this.quad = new THREE.Mesh(geometry, this.material(LIGHT_VERTEX, LIGHT_FRAGMENT));
      this.adopt(this.quad, -1000);
    }
    this.onChange();
  }

  private material(vertexShader: string, fragmentShader: string, blend = false): THREE.ShaderMaterial {
    // In the opaque queue and first in it, so the graph is drawn over it. Custom
    // blending still blends there; the buffer's own alpha is left alone.
    return new THREE.ShaderMaterial({
      ...(blend ? {
        blending: THREE.CustomBlending,
        blendSrcAlpha: THREE.ZeroFactor,
        blendDstAlpha: THREE.OneFactor,
      } : {}),
      uniforms: this.uniforms,
      vertexShader,
      fragmentShader,
      depthTest: false,
      depthWrite: false,
      toneMapped: false,
      side: THREE.DoubleSide,
    });
  }

  private adopt(object: THREE.Mesh | THREE.Points, order: number): void {
    object.renderOrder = order;
    object.frustumCulled = false;
    object.raycast = () => {};
    object.onBeforeRender = (renderer) => {
      const target = renderer.getRenderTarget();
      const pixels = target ? target.height : renderer.domElement.height;
      this.uniforms.uRatio.value = pixels / Math.max(1, this.height);
      this.uniforms.uInverse.value = target && renderer.toneMapping === THREE.ACESFilmicToneMapping ? 1 : 0;
      this.uniforms.uExposure.value = renderer.toneMappingExposure;
      this.uniforms.uLimit.value = target && this.look?.dark && order > -1000 ? BLOOM_LIMIT : 100;
      (object.material as THREE.ShaderMaterial).uniformsNeedUpdate = true;
    };
    this.group.add(object);
  }

  private colourOf(sprite: CanvasImageSource): [number, number, number] {
    let colour = this.colours.get(sprite);
    if (!colour) {
      const canvas = sprite as HTMLCanvasElement;
      const data = canvas.getContext('2d')!.getImageData(canvas.width / 2, canvas.height / 2, 1, 1).data;
      colour = [data[0] / 255, data[1] / 255, data[2] / 255];
      this.colours.set(sprite, colour);
    }
    return colour;
  }

  private hazeRow(sprite: CanvasImageSource): number {
    let row = this.hazeRows.get(sprite);
    if (row !== undefined) return row;
    const image = sprite as HTMLCanvasElement;
    row = this.hazeRows.size % HAZE_ROWS;
    this.hazeRows.set(sprite, row);
    if (!this.hazeCanvas) {
      this.hazeCanvas = document.createElement('canvas');
      this.hazeCanvas.width = image.width;
      this.hazeCanvas.height = image.height * HAZE_ROWS;
    }
    const context = this.hazeCanvas.getContext('2d')!;
    context.clearRect(0, row * image.height, image.width, image.height);
    context.drawImage(image, 0, row * image.height);
    this.hazeTexture?.dispose();
    this.hazeTexture = canvasTexture(this.hazeCanvas);
    this.uniforms.uHaze.value = this.hazeTexture;
    return row;
  }

  private createCloud(haze: boolean, count: number): THREE.Points | THREE.Mesh {
    const vertices = haze ? count * 4 : count;
    const geometry = new THREE.BufferGeometry();
    const attribute = (size: number) =>
      new THREE.BufferAttribute(new Float32Array(vertices * size), size).setUsage(THREE.DynamicDrawUsage);
    geometry.setAttribute('position', attribute(3));
    geometry.setAttribute('aColour', attribute(4));
    if (!haze) {
      const points = new THREE.Points(geometry, this.material(DOT_VERTEX, DOT_FRAGMENT, true));
      this.adopt(points, -999);
      return points;
    }
    geometry.setAttribute('uv', attribute(2));
    const index: number[] = [];
    for (let i = 0; i < count; i += 1) {
      const v = i * 4;
      index.push(v, v + 1, v + 2, v + 2, v + 1, v + 3);
    }
    geometry.setIndex(index);
    const mesh = new THREE.Mesh(geometry, this.material(HAZE_VERTEX, HAZE_FRAGMENT, true));
    this.adopt(mesh, -999);
    return mesh;
  }

  /**
   * Places the particles for this moment and camera. They are the scene
   * module's own, read back from its drawing calls, shifted by their depth as
   * the camera turns.
   */
  update(time: number, camera: THREE.Camera): void {
    const { look, particles, width, height } = this;
    if (!look || !particles || !this.light) return;
    camera.getWorldDirection(this.direction);
    const yaw = Math.atan2(this.direction.x, this.direction.z);
    const pitch = Math.asin(THREE.MathUtils.clamp(this.direction.y, -1, 1));
    if (this.homeYaw === null) {
      this.homeYaw = yaw;
      this.homePitch = pitch;
    }
    const shiftX = Math.sin(yaw - this.homeYaw) * 60;
    const shiftY = (pitch - this.homePitch) * 40;

    const haze = look.scene === 'clouds';
    this.cloud ??= this.createCloud(haze, particles.count);
    const geometry = this.cloud.geometry;
    const position = geometry.getAttribute('position') as THREE.BufferAttribute;
    const colour = geometry.getAttribute('aColour') as THREE.BufferAttribute;
    const uv = geometry.getAttribute('uv') as THREE.BufferAttribute | undefined;
    let i = 0;
    const place = (x: number, y: number, w: number, h: number) => {
      const near = 0.3 + particles.depth[this.order[i]];
      return { x: x + shiftX * near + w / 2, y: y + shiftY * near + h / 2 };
    };
    const recorder = {
      globalAlpha: 1,
      fillStyle: '',
      fillRect: (x: number, y: number, w: number, h: number) => {
        if (i >= particles.count) return;
        const at = place(x, y, w, h);
        const [r, g, b] = recorder.fillStyle.match(/\d+/g)!.map((part) => Number(part) / 255);
        position.setXYZ(i, at.x, at.y, -w);
        colour.setXYZW(i, r, g, b, recorder.globalAlpha);
        i += 1;
      },
      drawImage: (sprite: CanvasImageSource, x: number, y: number, w: number, h: number) => {
        if (i >= particles.count) return;
        const alpha = recorder.globalAlpha;
        const at = place(x, y, w, h);
        if (!haze) {
          const [r, g, b] = this.colourOf(sprite);
          position.setXYZ(i, at.x, at.y, w);
          colour.setXYZW(i, r, g, b, alpha);
        } else {
          const row = this.hazeRow(sprite);
          const top = 1 - row / HAZE_ROWS;
          const bottom = 1 - (row + 1) / HAZE_ROWS;
          for (let corner = 0; corner < 4; corner += 1) {
            const right = corner & 1;
            const low = corner >> 1;
            const v = i * 4 + corner;
            position.setXYZ(v, at.x + (right - 0.5) * w, at.y + (low - 0.5) * h, 0);
            uv!.setXY(v, right, low ? bottom : top);
            colour.setXYZW(v, 0, 0, 0, alpha);
          }
        }
        i += 1;
      },
    };
    drawParticles(recorder as unknown as CanvasRenderingContext2D, width, height, particles, time, look);
    position.needsUpdate = true;
    colour.needsUpdate = true;
    if (uv) uv.needsUpdate = true;
  }

  private disposeObject(object: THREE.Points | THREE.Mesh | null): void {
    if (!object) return;
    this.group.remove(object);
    object.geometry.dispose();
    (object.material as THREE.Material).dispose();
  }

  private clear(): void {
    clearTimeout(this.timer);
    this.disposeObject(this.cloud);
    this.disposeObject(this.quad);
    this.cloud = null;
    this.quad = null;
    this.particles = null;
    this.light?.dispose();
    this.light = null;
    this.hazeTexture?.dispose();
    this.hazeTexture = null;
    this.hazeCanvas = null;
    this.uniforms.uLight.value = null;
    this.uniforms.uHaze.value = null;
  }

  dispose(): void {
    this.look = null;
    this.clear();
    this.group.removeFromParent();
  }
}

/** Where a scene's light comes from and its tint, for the lights of the graph. */
export function backdropLight(scene: BackdropLook['scene']): { position: [number, number, number]; colour: string } {
  switch (scene) {
    case 'prism': return { position: [-18, 20, 12], colour: '#f2eee6' };
    case 'solar-system': return { position: [20, 16, 8], colour: '#ffd9ae' };
    case 'stars': return { position: [-10, 14, 14], colour: '#cfdcff' };
    default: return { position: [4, 24, 8], colour: '#dde6f5' };
  }
}
