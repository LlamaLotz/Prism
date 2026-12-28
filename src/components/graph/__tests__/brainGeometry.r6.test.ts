// @ts-ignore -- Vitest is supplied by the test runner (npx vitest), not the app bundle.
import { describe, expect, it } from 'vitest';
import {
  clampInsideBrainShell,
  corticalEnvelopePoint,
  generateBrainScaffold,
  measureCorticalContainment,
  placeNotesInBrain,
  type BrainLinkInput,
  type BrainNodeInput,
} from '../brainGeometry';

function buildVault(noteCount: number): { nodes: BrainNodeInput[]; links: BrainLinkInput[] } {
  const nodes: BrainNodeInput[] = [];
  const links: BrainLinkInput[] = [];
  const folders = ['Alpha', 'Beta', 'Gamma'];
  const usedFolders = new Set<string>();

  for (let i = 0; i < noteCount; i += 1) {
    const folder = folders[i % folders.length];
    usedFolders.add(folder);
    const id = `${folder}/Note ${i}.md`;
    nodes.push({
      id,
      title: `Note ${i}`,
      kind: 'note',
      exists: true,
      linksCount: i % 5,
    });
    if (i > 0 && i % 3 === 0) {
      links.push({ source: `${folders[(i - 1) % folders.length]}/Note ${i - 1}.md`, target: id, kind: 'link' });
    }
  }

  for (const folder of usedFolders) {
    const folderId = `folder:${folder}`;
    nodes.push({
      id: folderId,
      title: `📁 ${folder}`,
      kind: 'folder',
      folderPath: folder,
      exists: true,
      linksCount: noteCount,
    });
    for (let i = 0; i < noteCount; i += 1) {
      if (folders[i % folders.length] !== folder) continue;
      links.push({ source: folderId, target: `${folder}/Note ${i}.md`, kind: 'contains' });
    }
  }

  const topics = ['research', 'loose'];
  for (let t = 0; t < topics.length; t += 1) {
    const tag = topics[t];
    const topicId = `topic:${tag}`;
    nodes.push({
      id: topicId,
      title: `@${tag}`,
      kind: 'topic',
      tag,
      exists: true,
      linksCount: Math.max(1, Math.ceil(noteCount / topics.length)),
    });
    // Every topic hub owns at least one note so it is anchored to real members.
    for (let i = t; i < noteCount; i += topics.length * 2) {
      const folder = folders[i % folders.length];
      links.push({ source: topicId, target: `${folder}/Note ${i}.md`, kind: 'topic' });
    }
    if (noteCount <= t) {
      links.push({ source: topicId, target: `Alpha/Note 0.md`, kind: 'topic' });
    }
  }

  return { nodes, links };
}

describe('brainGeometry R6 cortical containment', () => {
  const scaffold = generateBrainScaffold();
  const minSide = scaffold.fissureWidth * 0.85;

  it('factors the anatomical envelope into corticalEnvelopePoint with mirrored hemispheres', () => {
    const samples: Array<[number, number, number]> = [
      [0.02, 1, 0],
      [0.6, 0.4, 0.7],
      [0.3, -0.7, 0.55],
      [0.25, 0.15, -0.95],
    ];
    for (const [ax, uy, uz] of samples) {
      const right = corticalEnvelopePoint(ax, uy, uz);
      const left = corticalEnvelopePoint(-ax, uy, uz);
      expect(right.every(Number.isFinite)).toBe(true);
      expect(left.every(Number.isFinite)).toBe(true);
      expect(right[0]).toBeGreaterThanOrEqual(scaffold.fissureWidth);
      expect(left[0]).toBeLessThanOrEqual(-scaffold.fissureWidth);
      expect(left[0]).toBeCloseTo(-right[0], 6);
      expect(left[1]).toBeCloseTo(right[1], 6);
      expect(left[2]).toBeCloseTo(right[2], 6);
    }
  });

  it('clamps outlying points and fissure-crossing points back inside the shell', () => {
    const wild: Array<[number, number, number, number]> = [
      [9, 8, 7, 1],
      [-9, -8, -7, 0],
      [0.001, 0.2, -0.3, 1],
      [-0.001, -0.2, 0.3, 0],
      [0.4, 5, -5, 1],
    ];
    for (const [x, y, z, hem] of wild) {
      const [cx, cy, cz] = clampInsideBrainShell(x, y, z, hem, minSide, 0.95);
      expect(Number.isFinite(cx) && Number.isFinite(cy) && Number.isFinite(cz)).toBe(true);
      expect(Math.abs(cx)).toBeGreaterThanOrEqual(minSide - 1e-6);
      expect(Math.sign(cx)).toBe(hem === 1 ? 1 : -1);
      const { radialDist, envelopeDist } = measureCorticalContainment(cx, cy, cz, hem);
      expect(radialDist).toBeLessThanOrEqual(envelopeDist * 0.96 + 1e-4);
    }
  });

  it('spreads a single dominant folder across both hemispheres and all lobes', () => {
    const nodes: BrainNodeInput[] = Array.from({ length: 300 }, (_, i) => ({
      id: `OnlyFolder/Note ${i}.md`,
      title: `Note ${i}`,
      kind: 'note' as const,
      exists: true,
      linksCount: 0,
    }));
    const placement = placeNotesInBrain(nodes, [], { nodeColor: '#38bdf8', scaffold });
    let left = 0;
    let right = 0;
    const regions = new Set<number>();
    for (let i = 0; i < placement.count; i += 1) {
      if (placement.hemispheres[i] === 0) left += 1;
      else right += 1;
      regions.add(placement.regions[i]);
    }
    expect(left).toBeGreaterThan(100);
    expect(right).toBeGreaterThan(100);
    expect(regions.size).toBe(4);
  });

  for (const noteCount of [2, 8, 25, 150, 550, 5000]) {
    it(`keeps every note, folder hub and topic hub inside the cortical shell (${noteCount} notes)`, () => {
      const { nodes, links } = buildVault(noteCount);
      const placement = placeNotesInBrain(nodes, links, { nodeColor: '#38bdf8', scaffold });
      expect(placement.count).toBe(nodes.length);

      let notes = 0;
      let folders = 0;
      let topics = 0;
      for (let i = 0; i < placement.count; i += 1) {
        const x = placement.positions[i * 3];
        const y = placement.positions[i * 3 + 1];
        const z = placement.positions[i * 3 + 2];
        const kind = placement.kinds[i];
        expect(Number.isFinite(x) && Number.isFinite(y) && Number.isFinite(z)).toBe(true);
        if (kind === 'note') notes += 1;
        else if (kind === 'folder') folders += 1;
        else if (kind === 'topic') topics += 1;

        // Hemisphere sign and longitudinal fissure clearance.
        const hemisphere = placement.hemispheres[i];
        expect(Math.sign(x)).toBe(hemisphere === 1 ? 1 : -1);
        expect(Math.abs(x)).toBeGreaterThanOrEqual(minSide - 1e-6);

        // Exact anatomical cortical envelope containment.
        const { radialDist, envelopeDist } = measureCorticalContainment(x, y, z, hemisphere);
        expect(
          radialDist,
          `${kind} ${placement.ids[i]} at (${x.toFixed(3)}, ${y.toFixed(3)}, ${z.toFixed(3)}) escaped the cortical shell`,
        ).toBeLessThanOrEqual(envelopeDist * 0.96 + 1e-4);
      }

      expect(notes).toBe(noteCount);
      expect(folders).toBeGreaterThan(0);
      expect(topics).toBeGreaterThan(0);
    });
  }
});
