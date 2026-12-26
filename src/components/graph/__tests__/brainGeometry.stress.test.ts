// @ts-ignore -- Vitest is supplied by the test runner (npx vitest), not the app bundle.
import { describe, expect, it } from 'vitest';
import {
  generateBrainScaffold,
  measureCorticalContainment,
  placeNotesInBrain,
  type BrainLinkInput,
  type BrainNodeInput,
} from '../brainGeometry';

interface StressVault {
  nodes: BrainNodeInput[];
  links: BrainLinkInput[];
  noteCount: number;
  folderHubs: number;
  topicHubs: number;
}

const FOLDERS = ['Alpha', 'Beta', 'Gamma'] as const;
const TOPICS = ['research', 'loose'] as const;

/** Synthetic vault with 10k/100k notes plus folder and topic hubs. */
function buildStressVault(noteCount: number): StressVault {
  const nodes: BrainNodeInput[] = new Array(noteCount + FOLDERS.length + TOPICS.length);
  for (let i = 0; i < noteCount; i += 1) {
    const folder = FOLDERS[i % FOLDERS.length];
    nodes[i] = {
      id: `${folder}/Note ${i}.md`,
      title: `Note ${i}`,
      kind: 'note',
      exists: true,
      linksCount: i % 5,
    };
  }
  let cursor = noteCount;
  for (const folder of FOLDERS) {
    nodes[cursor++] = {
      id: `folder:${folder}`,
      title: folder,
      kind: 'folder',
      folderPath: folder,
      exists: true,
      linksCount: noteCount,
    };
  }
  for (const topic of TOPICS) {
    nodes[cursor++] = {
      id: `topic:${topic}`,
      title: `@${topic}`,
      kind: 'topic',
      tag: topic,
      exists: true,
      linksCount: Math.ceil(noteCount / TOPICS.length),
    };
  }

  const links: BrainLinkInput[] = [];
  for (let i = 40; i < noteCount; i += 40) {
    links.push({
      source: `${FOLDERS[(i - 40) % FOLDERS.length]}/Note ${i - 40}.md`,
      target: `${FOLDERS[i % FOLDERS.length]}/Note ${i}.md`,
      kind: 'link',
    });
  }
  for (let i = 0; i < noteCount; i += 100) {
    links.push({
      source: `folder:${FOLDERS[i % FOLDERS.length]}`,
      target: `${FOLDERS[i % FOLDERS.length]}/Note ${i}.md`,
      kind: 'contains',
    });
  }
  for (let i = 0; i < noteCount; i += 25) {
    links.push({
      source: `topic:${TOPICS[(i / 25) % TOPICS.length]}`,
      target: `${FOLDERS[i % FOLDERS.length]}/Note ${i}.md`,
      kind: 'topic',
    });
  }

  return {
    nodes,
    links,
    noteCount,
    folderHubs: FOLDERS.length,
    topicHubs: TOPICS.length,
  };
}

describe('brainGeometry stress (10k & 100k notes)', () => {
  const scaffold = generateBrainScaffold();
  const minSide = scaffold.fissureWidth * 0.85;

  for (const noteCount of [10_000, 100_000]) {
    it(
      `places ${noteCount.toLocaleString('en-US')} notes + hubs with linear timing and zero escapes`,
      () => {
        const { nodes, links, folderHubs, topicHubs } = buildStressVault(noteCount);
        const started = performance.now();
        const placement = placeNotesInBrain(nodes, links, {
          nodeColor: '#38bdf8',
          scaffold,
        });
        const durationMs = performance.now() - started;
        console.log(
          `[brainGeometry stress] ${noteCount.toLocaleString('en-US')} notes (${nodes.length} nodes, ${links.length} links) placed in ${durationMs.toFixed(1)} ms`,
        );

        expect(placement.count).toBe(nodes.length);
        expect(placement.ids).toHaveLength(nodes.length);

        // Zero NaN / Infinity across every numeric output array.
        const arrays: Array<[string, Float32Array]> = [
          ['positions', placement.positions],
          ['colors', placement.colors],
          ['sizes', placement.sizes],
          ['hdr', placement.hdr],
          ['phases', placement.phases],
        ];
        let nonFinite = 0;
        for (const [name, array] of arrays) {
          expect(array.length, `${name} length`).toBeGreaterThan(0);
          for (let i = 0; i < array.length; i += 1) {
            if (!Number.isFinite(array[i])) nonFinite += 1;
          }
        }
        expect(nonFinite, 'NaN/Infinity values in placement arrays').toBe(0);
        expect(Number.isFinite(placement.pointSize) && placement.pointSize > 0).toBe(true);
        expect(placement.domainCount).toBeGreaterThan(0);
        expect(placement.domainRegions.every((value) => value < 4)).toBe(true);
        expect(placement.domainHemispheres.every((value) => value <= 1)).toBe(true);

        // 100% of notes and hubs remain inside the anatomical cortical shell,
        // on their hemisphere side, clear of the longitudinal fissure.
        let finiteViolations = 0;
        let hemisphereViolations = 0;
        let fissureViolations = 0;
        let shellViolations = 0;
        const positions = placement.positions;
        for (let i = 0; i < placement.count; i += 1) {
          const x = positions[i * 3];
          const y = positions[i * 3 + 1];
          const z = positions[i * 3 + 2];
          if (!Number.isFinite(x) || !Number.isFinite(y) || !Number.isFinite(z)) {
            finiteViolations += 1;
            continue;
          }
          const hemisphere = placement.hemispheres[i];
          if (Math.sign(x) !== (hemisphere === 1 ? 1 : -1)) hemisphereViolations += 1;
          if (Math.abs(x) < minSide - 1e-6) fissureViolations += 1;
          const { radialDist, envelopeDist } = measureCorticalContainment(x, y, z, hemisphere);
          if (!(radialDist <= envelopeDist * 0.96 + 1e-4)) shellViolations += 1;
        }

        expect(finiteViolations, 'non-finite positions').toBe(0);
        expect(hemisphereViolations, 'nodes on the wrong hemisphere side').toBe(0);
        expect(fissureViolations, 'nodes inside the longitudinal fissure').toBe(0);
        expect(shellViolations, 'nodes escaped the cortical shell').toBe(0);
        const insidePercent = ((placement.count - shellViolations) / placement.count) * 100;
        expect(insidePercent).toBe(100);

        const kinds = new Map<string, number>();
        for (const kind of placement.kinds) kinds.set(kind, (kinds.get(kind) ?? 0) + 1);
        expect(kinds.get('note')).toBe(noteCount);
        expect(kinds.get('folder')).toBe(folderHubs);
        expect(kinds.get('topic')).toBe(topicHubs);
        expect(placement.domainLabels.length).toBeGreaterThanOrEqual(folderHubs);

        // O(N) placement must finish comfortably under the 3s budget.
        expect(durationMs, `${noteCount} note placement took ${durationMs.toFixed(0)} ms`).toBeLessThan(3000);
      },
      45_000,
    );
  }
});
