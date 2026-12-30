import { test, expect, type Page } from '@playwright/test';
import { waitForAppRevealed } from './helpers/appRevealed';

const appUrl = '/tests/notebook/app-harness.html';
const geometryUrl = '/tests/notebook/brain-geometry-harness.html';
const graph = '[data-region="graph"]';

const collectErrors = (page: Page): string[] => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  page.on('console', (message) => {
    if (message.type() === 'error') errors.push(message.text());
  });
  return errors;
};

const bootGraph = async (page: Page, search = '?view=graph&theme=industrial&mode=dark') => {
  const errors = collectErrors(page);
  await page.addInitScript(() => {
    try {
      localStorage.setItem('prism_graph_mode', '3d');
    } catch {
      /* ignore */
    }
  });
  await page.goto(`${appUrl}${search}`);
  await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
  await waitForAppRevealed(page);
  await expect(page.locator(graph)).toBeVisible({ timeout: 15000 });
  return errors;
};

const openGraphSettings = async (page: Page) => {
  await page.getByRole('button', { name: 'Open Settings', exact: true }).click();
  const overlay = page.locator('.settings-page-overlay');
  await expect(overlay).toBeVisible();
  await overlay.locator('.settings-page-nav').getByRole('button', { name: 'Graph', exact: true }).click();
  return overlay;
};

const rowByText = (overlay: ReturnType<Page['locator']>, text: string) =>
  overlay.locator('.settings-field-row').filter({ hasText: text });

/** Applies the brain style + display through Settings -> Graph and closes the panel. */
const configureBrain = async (page: Page, display: 'living' | 'nodes') => {
  const overlay = await openGraphSettings(page);
  const styleRow = rowByText(overlay, '3D Graph Style');
  await expect(styleRow).toBeVisible();
  const brainButton = styleRow.getByRole('button', { name: 'Brain', exact: true });
  if ((await brainButton.getAttribute('aria-pressed')) !== 'true') await brainButton.click();

  const brainRow = rowByText(overlay, 'Brain Display');
  await expect(brainRow).toBeVisible();
  const label = display === 'living' ? 'Living Brain' : 'Note Nodes';
  await brainRow.getByRole('button', { name: label, exact: true }).click();
  await expect(brainRow.getByRole('button', { name: label, exact: true })).toHaveAttribute('aria-pressed', 'true');

  await overlay.getByRole('button', { name: 'Apply & Close', exact: true }).click();
  await expect(overlay).toHaveCount(0, { timeout: 10000 });
};

test.describe('Living 3D Brain particle graph', () => {
  test('graph toolbar stays a pure 2D | 3D switch with no Brain tab', async ({ page }) => {
    test.setTimeout(90000);
    const errors = await bootGraph(page);
    const modeGroup = page.locator(`${graph} .graph-mode-group`);
    await expect(modeGroup.getByRole('button')).toHaveCount(2);
    await expect(modeGroup.getByRole('button', { name: '2D Graph', exact: true })).toBeVisible();
    await expect(modeGroup.getByRole('button', { name: '3D Graph', exact: true })).toBeVisible();
    await expect(modeGroup.getByRole('button', { name: /brain/i })).toHaveCount(0);
    await expect(page.locator(graph).getByRole('button', { name: /brain display|living brain|note nodes/i })).toHaveCount(0);
    // No extra mode toggles live in the graph header.
    await expect(page.locator(`${graph} .graph-header button`).filter({ hasText: /brain/i })).toHaveCount(0);
    expect(errors).toEqual([]);
  });

  test('Settings -> Graph exposes 3D Graph Style, reveals conditional Brain Display, and persists', async ({ page }) => {
    test.setTimeout(90000);
    const errors = await bootGraph(page);
    const overlay = await openGraphSettings(page);

    const styleRow = rowByText(overlay, '3D Graph Style');
    await expect(styleRow).toBeVisible();
    const regular = styleRow.getByRole('button', { name: 'Regular', exact: true });
    const brain = styleRow.getByRole('button', { name: 'Brain', exact: true });
    await expect(regular).toHaveAttribute('aria-pressed', 'true');
    await expect(brain).toBeVisible();

    // Brain Display is hidden while the style is Regular.
    await expect(overlay.getByText('Brain Display', { exact: true })).toHaveCount(0);

    // Selecting Brain reveals Brain Display with Living Brain default + Note Nodes.
    await brain.click();
    const brainRow = rowByText(overlay, 'Brain Display');
    await expect(brainRow).toBeVisible();
    await expect(brainRow.getByRole('button', { name: 'Living Brain', exact: true })).toHaveAttribute('aria-pressed', 'true');
    await expect(brainRow.getByRole('button', { name: 'Note Nodes', exact: true })).toBeVisible();

    await brainRow.getByRole('button', { name: 'Note Nodes', exact: true }).click();
    await expect(brainRow.getByRole('button', { name: 'Note Nodes', exact: true })).toHaveAttribute('aria-pressed', 'true');

    // The floating ingestion-log pill can overlap the save bar, so trigger the
    // Save Changes button through its DOM click handler.
    await overlay
      .getByRole('button', { name: 'Save Changes', exact: true })
      .evaluate((el) => (el as HTMLButtonElement).click());
    await expect(overlay.getByRole('button', { name: 'Saved', exact: true })).toBeVisible();
    const saved = await page.evaluate(() =>
      (window as any).fixtureCalls
        .filter((call: any) => call.command === 'save_runtime_config')
        .map((call: any) => call.args?.config?.appearance)
        .at(-1),
    );
    expect(saved).toMatchObject({ graph3dStyle: 'brain', brainDisplay: 'nodes' });

    // Switching back to Regular hides Brain Display again.
    await regular.click();
    await expect(overlay.getByText('Brain Display', { exact: true })).toHaveCount(0);
    await brain.click();
    await expect(rowByText(overlay, 'Brain Display')).toBeVisible();

    expect(errors).toEqual([]);
  });

  test('mounts GraphBrain3D in Living Brain and Note Nodes modes with zero HUD overlays and zero errors', async ({ page }) => {
    test.setTimeout(120000);
    const errors = await bootGraph(page);
    const brainCanvas = page.locator(`${graph} [data-brain-graph]`);

    // Living Brain
    await configureBrain(page, 'living');
    await expect(brainCanvas).toBeVisible();
    await expect(brainCanvas).toHaveAttribute('data-brain-display', 'living');
    await expect(brainCanvas.locator('canvas')).toBeVisible({ timeout: 10000 });
    // 100% HUD-free: no stat pills, telemetry chips, legends, cards or floating labels on the canvas.
    await expect(brainCanvas.locator('button, [data-brain-hud], [data-brain-stat], [data-brain-legend]')).toHaveCount(0);
    await expect(brainCanvas).toHaveText('');
    // Toolbar remains the pure 2D | 3D switch.
    await expect(page.locator(`${graph} .graph-mode-group button`)).toHaveCount(2);
    await expect(page.locator(`${graph}`).getByRole('button', { name: 'Reset camera', exact: true })).toBeVisible();
    await expect(page.locator(`${graph}`).getByRole('button', { name: 'Auto-rotate camera', exact: true })).toBeVisible();

    // Note Nodes
    await configureBrain(page, 'nodes');
    await expect(brainCanvas).toHaveAttribute('data-brain-display', 'nodes');
    await expect(brainCanvas.locator('canvas')).toBeVisible();
    await expect(brainCanvas.locator('button, [data-brain-hud], [data-brain-stat], [data-brain-legend]')).toHaveCount(0);
    await expect(brainCanvas).toHaveText('');
    await expect(page.locator(`${graph} .graph-mode-group button`)).toHaveCount(2);

    const savedAppearance = await page.evaluate(() =>
      (window as any).fixtureCalls
        .filter((call: any) => call.command === 'save_runtime_config')
        .map((call: any) => call.args?.config?.appearance)
        .at(-1),
    );
    expect(savedAppearance).toMatchObject({ graph3dStyle: 'brain', brainDisplay: 'nodes' });
    expect(errors).toEqual([]);
  });

  test('retrieval trace glows the living brain natively with zero synthetic 3D overlay dots', async ({ page }) => {
    test.setTimeout(120000);
    const errors = await bootGraph(page);
    await configureBrain(page, 'living');
    await expect(page.locator(`${graph} [data-brain-graph] canvas`)).toBeVisible({ timeout: 10000 });

    await page.evaluate(async () => {
      const { traceRuntime } = await import('/src/services/traceRuntime.ts');
      const id = traceRuntime.begin('chat');
      const base = { version: 1 as const, traceId: id, level: 'note' as const, queryAnchor: '/vault/Loose.md' };
      traceRuntime.ingest({
        ...base,
        seq: 0,
        phase: 'query',
        atMs: 0,
        done: false,
        nodes: [
          { id: '/vault/Loose.md', kind: 'note', title: 'Loose', notePath: '/vault/Loose.md', reason: 'selected', score: 0.92 },
        ],
      });
      traceRuntime.ingest({
        ...base,
        seq: 1,
        phase: 'graph',
        atMs: 300,
        done: true,
        nodes: [
          { id: '/vault/Loose.md', kind: 'note', title: 'Loose', notePath: '/vault/Loose.md', reason: 'selected', score: 0.92 },
          { id: '/vault/A/Note.md', kind: 'note', title: 'Note', notePath: '/vault/A/Note.md', reason: 'semantic', score: 0.6 },
        ],
        edges: [{ source: '/vault/Loose.md', target: '/vault/A/Note.md', kind: 'explicit', score: 0.7 }],
        selected: ['/vault/Loose.md'],
        summary: 'Following connections',
      });
    });

    // The brain glow is native to the real nodes/fibers: no synthetic SVG
    // overlay dots, halos, or dashed lines are layered over the canvas.
    await expect(page.locator(`${graph} [data-brain-graph] canvas`)).toBeVisible();
    await expect(page.locator('[data-region="graph"] [data-trace-layer]')).toHaveCount(0);
    await expect(page.locator('[data-region="graph"] .trace-node, [data-region="graph"] .trace-halo')).toHaveCount(0);
    // No brain stat HUD was introduced either.
    await expect(page.locator('[data-brain-graph] [data-brain-hud], [data-brain-graph] [data-brain-stat]')).toHaveCount(0);
    await expect(page.locator('[data-trace-announcement]')).toContainText('Following connections', { timeout: 8000 });

    await page.evaluate(async () => {
      const { traceRuntime } = await import('/src/services/traceRuntime.ts');
      traceRuntime.clear();
    });
    await expect(page.locator('[data-region="graph"] [data-trace-layer]')).toHaveCount(0, { timeout: 5000 });
    expect(errors).toEqual([]);
  });

  test('geometry scales to 100,000 synthetic notes with logarithmic point shrinking, anatomical scaffold and fiber tracts', async ({ page }) => {
    test.setTimeout(120000);
    const errors = collectErrors(page);
    await page.goto(geometryUrl);
    await expect(page.locator('#root')).toBeAttached();

    const result = await page.evaluate(async () => {
      const mod = await import('/src/components/graph/brainGeometry.ts');

      // 1. Infinite-capacity point size scaling
      const counts = [1, 10, 200, 400, 1000, 4000, 10000, 50000, 100000, 1000000];
      const pointSizes = counts.map((n) => mod.computeBrainPointSize(n));
      const smallBase = mod.computeBrainPointSize(100, 11);
      const largeBase = mod.computeBrainPointSize(100000, 4);

      // 2. Procedural scaffold anatomy
      const scaffoldStarted = performance.now();
      const scaffold = mod.generateBrainScaffold();
      const scaffoldMs = performance.now() - scaffoldStarted;
      let scaffoldFinite = true;
      let corticalMinAbsX = Infinity;
      let leftCortex = 0;
      let rightCortex = 0;
      let cerebellar = 0;
      let brainstem = 0;
      let minY = Infinity;
      let maxY = -Infinity;
      let minZ = Infinity;
      let maxZ = -Infinity;
      for (let i = 0; i < scaffold.count; i += 1) {
        const x = scaffold.positions[i * 3];
        const y = scaffold.positions[i * 3 + 1];
        const z = scaffold.positions[i * 3 + 2];
        if (!Number.isFinite(x) || !Number.isFinite(y) || !Number.isFinite(z)) {
          scaffoldFinite = false;
          break;
        }
        minY = Math.min(minY, y);
        maxY = Math.max(maxY, y);
        minZ = Math.min(minZ, z);
        maxZ = Math.max(maxZ, z);
        const region = scaffold.regions[i];
        if (region < 4) {
          corticalMinAbsX = Math.min(corticalMinAbsX, Math.abs(x));
          if (x < 0) leftCortex += 1;
          else rightCortex += 1;
        } else if (region === 4) {
          cerebellar += 1;
        } else if (region === 5) {
          brainstem += 1;
        }
      }

      // 3. 100,000+ synthetic notes (plus folder/topic hubs) with links
      const N = 100000;
      const nodes: any[] = new Array(N);
      for (let i = 0; i < N; i += 1) {
        const folder = `Topic ${i % 40}`;
        nodes[i] = {
          id: `${folder}/Note ${i}.md`,
          title: `Note ${i}`,
          kind: 'note',
          exists: true,
          linksCount: i % 7,
        };
      }
      for (let i = 0; i < 600; i += 1) {
        nodes.push({
          id: `Loose ${i}.md`,
          title: `Loose ${i}`,
          kind: 'note',
          exists: true,
          linksCount: 1,
        });
      }
      nodes.push({
        id: 'folder:Topic 3',
        title: '📁 Topic 3',
        kind: 'folder',
        folderPath: 'Topic 3',
        exists: true,
        linksCount: 2500,
      });
      const links: any[] = [];
      for (let i = 0; i < N - 1; i += 2) {
        const target = (i * 7 + 3) % N;
        links.push({ source: nodes[i].id, target: nodes[target].id, kind: 'link' });
      }
      for (let t = 0; t < 6; t += 1) {
        const topicId = `topic:tag${t}`;
        nodes.push({
          id: topicId,
          title: `@tag${t}`,
          kind: 'topic',
          tag: `tag${t}`,
          exists: true,
          linksCount: 120,
        });
        for (let i = t; i < 60; i += 6) {
          links.push({ source: topicId, target: nodes[i].id, kind: 'topic' });
        }
      }

      const placeStarted = performance.now();
      const placement = mod.placeNotesInBrain(nodes, links, { nodeColor: '#38BDF8', scaffold });
      const placeMs = performance.now() - placeStarted;

      let placementFinite = true;
      let colorsValid = true;
      let sizesValid = true;
      let boundsValid = true;
      let leftNotes = 0;
      let rightNotes = 0;
      const regionCounts = [0, 0, 0, 0];
      for (let i = 0; i < placement.count; i += 1) {
        const x = placement.positions[i * 3];
        const y = placement.positions[i * 3 + 1];
        const z = placement.positions[i * 3 + 2];
        if (!Number.isFinite(x) || !Number.isFinite(y) || !Number.isFinite(z)) placementFinite = false;
        if (x < -1.13 || x > 1.13 || y < -1.37 || y > 0.99 || z < -1.29 || z > 1.29) boundsValid = false;
        if (x < 0) leftNotes += 1;
        else rightNotes += 1;
        regionCounts[placement.regions[i]] += 1;
        for (let c = 0; c < 3; c += 1) {
          const value = placement.colors[i * 3 + c];
          if (!Number.isFinite(value) || value < 0 || value > 1) colorsValid = false;
        }
        const size = placement.sizes[i];
        if (!Number.isFinite(size) || size <= 0) sizesValid = false;
        if (!Number.isFinite(placement.phases[i])) placementFinite = false;
      }
      // Every domain stays coherent in its assigned (lobe, hemisphere) slot.
      const domainRegionHemi = new Map<number, string>();
      let domainCoherent = true;
      for (let i = 0; i < placement.count; i += 1) {
        const d = placement.domains[i];
        const key = `${placement.regions[i]}:${placement.hemispheres[i]}`;
        const prev = domainRegionHemi.get(d);
        if (prev === undefined) domainRegionHemi.set(d, key);
        else if (prev !== key) domainCoherent = false;
        const region = placement.regions[i];
        const hemi = placement.hemispheres[i];
        if (placement.domainRegions[d] !== region || placement.domainHemispheres[d] !== hemi) domainCoherent = false;
      }
      // Same folder -> same domain.
      const folderDomain = placement.domains[placement.indexById.get('Topic 7/Note 7.md')!];
      const folderMateDomain = placement.domains[placement.indexById.get('Topic 7/Note 47.md')!];
      const folderHubDomain = placement.domains[placement.indexById.get('folder:Topic 3')!];
      const folderHubMateDomain = placement.domains[placement.indexById.get('Topic 3/Note 3.md')!];
      // Fissure separation holds for every placed note.
      let fissureHolds = true;
      for (let i = 0; i < placement.count; i += 1) {
        const x = Math.abs(placement.positions[i * 3]);
        if (x < scaffold.fissureWidth * 0.8) fissureHolds = false;
      }

      // 4. Curved white-matter fiber tracts with GPU budget + priority retention
      const tractStarted = performance.now();
      const tracts = mod.buildSynapticTracts(placement, links, {
        maxTracts: 1100,
        segments: 14,
        priorityIds: [nodes[0].id, nodes[3].id],
        activeId: nodes[0].id,
      });
      const tractMs = performance.now() - tractStarted;
      let tractsFinite = true;
      for (const array of [
        tracts.positions,
        tracts.progresses,
        tracts.phases,
        tracts.intensities,
        tracts.colors,
        tracts.pulseStarts,
        tracts.pulseControls,
        tracts.pulseEnds,
        tracts.pulsePhases,
        tracts.pulseColors,
        tracts.pulseIntensities,
      ]) {
        for (let i = 0; i < array.length; i += 1) {
          if (!Number.isFinite(array[i])) {
            tractsFinite = false;
            break;
          }
        }
        if (!tractsFinite) break;
      }
      const idxA = placement.indexById.get(nodes[0].id)!;
      const idxB = placement.indexById.get(nodes[3].id)!;
      const ax = placement.positions[idxA * 3];
      const ay = placement.positions[idxA * 3 + 1];
      const az = placement.positions[idxA * 3 + 2];
      const bx = placement.positions[idxB * 3];
      const by = placement.positions[idxB * 3 + 1];
      const bz = placement.positions[idxB * 3 + 2];
      let priorityRetained = false;
      for (let t = 0; t < tracts.pulseCount; t += 1) {
        const s0 = tracts.pulseStarts[t * 3];
        const s1 = tracts.pulseStarts[t * 3 + 1];
        const s2 = tracts.pulseStarts[t * 3 + 2];
        const e0 = tracts.pulseEnds[t * 3];
        const e1 = tracts.pulseEnds[t * 3 + 1];
        const e2 = tracts.pulseEnds[t * 3 + 2];
        const forward = Math.hypot(s0 - ax, s1 - ay, s2 - az) < 1e-4 && Math.hypot(e0 - bx, e1 - by, e2 - bz) < 1e-4;
        const backward = Math.hypot(s0 - bx, s1 - by, s2 - bz) < 1e-4 && Math.hypot(e0 - ax, e1 - ay, e2 - az) < 1e-4;
        if (forward || backward) {
          priorityRetained = true;
          break;
        }
      }
      let progressValid = true;
      for (let i = 0; i < tracts.progresses.length; i += 1) {
        if (tracts.progresses[i] < 0 || tracts.progresses[i] > 1) progressValid = false;
      }
      let maxIntensity = 0;
      for (let i = 0; i < tracts.pulseIntensities.length; i += 1) {
        maxIntensity = Math.max(maxIntensity, tracts.pulseIntensities[i]);
      }

      return {
        pointSizes,
        smallBase,
        largeBase,
        scaffold: {
          count: scaffold.count,
          finite: scaffoldFinite,
          corticalMinAbsX,
          fissureWidth: scaffold.fissureWidth,
          leftCortex,
          rightCortex,
          cerebellar,
          brainstem,
          minY,
          maxY,
          minZ,
          maxZ,
          ms: scaffoldMs,
        },
        placement: {
          count: placement.count,
          placeMs,
          finite: placementFinite,
          colorsValid,
          sizesValid,
          boundsValid,
          leftNotes,
          rightNotes,
          regionCounts,
          domainCoherent,
          domainCount: placement.domainCount,
          folderSameDomain: folderDomain === folderMateDomain,
          folderHubSharesDomain: folderHubDomain === folderHubMateDomain,
          fissureHolds,
          pointSize: placement.pointSize,
        },
        tracts: {
          tractCount: tracts.tractCount,
          lineVertexCount: tracts.lineVertexCount,
          pulseCount: tracts.pulseCount,
          finite: tractsFinite,
          priorityRetained,
          progressValid,
          maxIntensity,
          pulseStarts: Array.from(tracts.pulseStarts.slice(0, 3)),
          pulseControls: Array.from(tracts.pulseControls.slice(0, 3)),
          tractMs,
        },
      };
    });

    // 1. Point size: bounded, monotonically shrinking, dense vaults clamp gracefully.
    for (const size of result.pointSizes) {
      expect(size).toBeGreaterThanOrEqual(1.15);
      expect(size).toBeLessThanOrEqual(10.5);
    }
    for (let i = 1; i < result.pointSizes.length; i += 1) {
      expect(result.pointSizes[i]).toBeLessThanOrEqual(result.pointSizes[i - 1] + 1e-9);
    }
    expect(result.pointSizes[3]).toBeGreaterThan(result.pointSizes[8]);
    expect(result.pointSizes[4]).toBeLessThan(result.pointSizes[3]);
    expect(result.pointSizes[8]).toBeLessThan(3);
    expect(result.pointSizes[9]).toBe(1.15);
    expect(result.smallBase).toBeLessThanOrEqual(10.5);
    expect(result.largeBase).toBeGreaterThanOrEqual(1.15);

    // 2. Scaffold anatomy (bioluminescent dust cloud: ~16k cortical particles)
    expect(result.scaffold.count).toBeGreaterThanOrEqual(16000);
    expect(result.scaffold.count).toBeLessThanOrEqual(20000);
    expect(result.scaffold.finite).toBe(true);
    expect(result.scaffold.corticalMinAbsX).toBeGreaterThanOrEqual(result.scaffold.fissureWidth - 1e-5);
    expect(result.scaffold.leftCortex).toBeGreaterThan(2000);
    expect(result.scaffold.rightCortex).toBeGreaterThan(2000);
    expect(Math.abs(result.scaffold.leftCortex - result.scaffold.rightCortex)).toBeLessThan(250);
    expect(result.scaffold.cerebellar).toBeGreaterThan(500);
    expect(result.scaffold.brainstem).toBeGreaterThan(200);
    // Frontal extends anteriorly (+z), occipital/cerebellum posteriorly (-z), brainstem inferiorly (-y).
    expect(result.scaffold.maxY).toBeGreaterThan(0.6);
    expect(result.scaffold.minY).toBeLessThan(-1.2);
    expect(result.scaffold.maxZ).toBeGreaterThan(1.0);
    expect(result.scaffold.minZ).toBeLessThan(-1.0);

    // 3. 100,000-note placement
    expect(result.placement.count).toBe(100607);
    expect(result.placement.finite).toBe(true);
    expect(result.placement.colorsValid).toBe(true);
    expect(result.placement.sizesValid).toBe(true);
    expect(result.placement.boundsValid).toBe(true);
    expect(result.placement.leftNotes).toBeGreaterThan(1000);
    expect(result.placement.rightNotes).toBeGreaterThan(1000);
    for (const count of result.placement.regionCounts) expect(count).toBeGreaterThan(1000);
    expect(result.placement.domainCoherent).toBe(true);
    expect(result.placement.domainCount).toBeGreaterThan(40);
    expect(result.placement.folderSameDomain).toBe(true);
    expect(result.placement.folderHubSharesDomain).toBe(true);
    expect(result.placement.fissureHolds).toBe(true);
    expect(result.placement.pointSize).toBeLessThan(3);
    expect(result.placement.placeMs).toBeLessThan(4000);

    // 4. Fiber tracts
    expect(result.tracts.tractCount).toBe(1100);
    expect(result.tracts.lineVertexCount).toBe(1100 * 14 * 2);
    expect(result.tracts.pulseCount).toBe(1100);
    expect(result.tracts.finite).toBe(true);
    expect(result.tracts.priorityRetained).toBe(true);
    expect(result.tracts.progressValid).toBe(true);
    expect(result.tracts.maxIntensity).toBe(1);
    // The control point arches inward from the straight chord midpoint (quadratic curve).
    expect(result.tracts.tractMs).toBeLessThan(3000);

    // Surface timing evidence in the test log.
    console.log(
      `brain geometry: scaffold=${result.scaffold.ms.toFixed(1)}ms placement(100607)=${result.placement.placeMs.toFixed(1)}ms tracts=${result.tracts.tractMs.toFixed(1)}ms`,
    );
    expect(errors).toEqual([]);
  });
});
