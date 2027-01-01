import { test, expect, type Page } from '@playwright/test';

/**
 * R3 frontend polish gates:
 *  - Color Scheme is strictly Light | Dark | Pure Black (After Dark removed).
 *  - Live typography applies --font-sans/--font-heading/--font-display/
 *    --font-editor/--font-mono, persists on save and previews inside Settings.
 *  - AI Assistant scrollbar width is stable across [data-autoscrolling].
 *  - VaultBranchedTree rails terminate flush with the last curve (no marker
 *    overhang) and re-measure after expand/collapse transitions.
 *  - 3D Brain geometry includes folder/topic tracts, expanded small-vault
 *    spacing with distinct hub offsets and a 1,000,000-note anti-whiteout
 *    exposure model.
 *  - Settings -> Graph -> Bioluminescence persists and drives both Regular 3D
 *    and 3D Brain with zero console/page errors.
 */

const appUrl = '/tests/notebook/app-harness.html';
const geometryUrl = '/tests/notebook/brain-geometry-harness.html';
const studyUrl = '/tests/notebook/study-harness.html';

const collectErrors = (page: Page): string[] => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  page.on('console', (message) => {
    if (message.type() === 'error') errors.push(message.text());
  });
  return errors;
};

const waitSettled = async (page: Page) => {
  await expect(page.locator('.app-shell-reveal[data-revealed="settled"]')).toBeVisible({
    timeout: 45000,
  });
};

const openSettings = async (page: Page, section: string) => {
  await page.getByRole('button', { name: 'Open Settings', exact: true }).click();
  const overlay = page.locator('.settings-page-overlay');
  await expect(overlay).toBeVisible({ timeout: 15000 });
  await overlay.locator('.settings-page-nav').getByRole('button', { name: section, exact: true }).click();
  return overlay;
};

const saveSettings = async (overlay: ReturnType<Page['locator']>) => {
  await overlay.getByRole('button', { name: 'Save Changes', exact: true }).click();
  await expect(overlay.getByRole('button', { name: 'Saved', exact: true })).toBeVisible({
    timeout: 10000,
  });
};

const latestSavedAppearance = (page: Page) =>
  page.evaluate(() =>
    (window as any).fixtureCalls
      .filter((call: any) => call.command === 'save_runtime_config')
      .map((call: any) => call.args?.config?.appearance)
      .at(-1),
  );

const rootFontToken = (page: Page, token: string) =>
  page.evaluate(
    (name) => getComputedStyle(document.documentElement).getPropertyValue(name).trim(),
    token,
  );

// ---------------------------------------------------------------------------
// 1. Color Scheme: only Light | Dark | Pure Black
// ---------------------------------------------------------------------------

test('Settings -> Appearance -> Color Scheme offers only Light, Dark and Pure Black', async ({ page }) => {
  test.setTimeout(120000);
  const errors = collectErrors(page);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`${appUrl}?view=editor&theme=industrial&mode=dark`);
  await waitSettled(page);
  const overlay = await openSettings(page, 'Appearance');
  const scheme = overlay.locator('.settings-segmented[aria-label="Color Scheme"]');
  await expect(scheme).toBeVisible();
  const labels = await scheme
    .locator('button')
    .evaluateAll((buttons) => buttons.map((button) => button.textContent?.trim()));
  expect(labels).toEqual(['Light', 'Dark', 'Pure Black']);
  await expect(overlay.getByText('After Dark', { exact: false })).toHaveCount(0);
  await expect(overlay.getByText('Pure Black uses a true OLED #000 canvas.', { exact: true })).toBeVisible();

  await scheme.getByRole('button', { name: 'Pure Black', exact: true }).click();
  await saveSettings(overlay);
  await expect
    .poll(() =>
      page.evaluate(() => {
        const classes = document.documentElement.classList;
        return classes.contains('mode-dark') && classes.contains('dark-pure-black') && !classes.contains('dark-after-dark');
      }),
    )
    .toBe(true);
  await expect.poll(async () => (await latestSavedAppearance(page))?.darkVariant).toBe('pure-black');

  await scheme.getByRole('button', { name: 'Dark', exact: true }).click();
  await saveSettings(overlay);
  await expect
    .poll(() =>
      page.evaluate(() => {
        const classes = document.documentElement.classList;
        return classes.contains('mode-dark') && !classes.contains('dark-pure-black') && !classes.contains('dark-after-dark');
      }),
    )
    .toBe(true);
  await expect.poll(async () => (await latestSavedAppearance(page))?.darkVariant).toBe('default');
  expect(errors).toEqual([]);
});

test('legacy saved After Dark setting migrates safely to Dark', async ({ page }) => {
  test.setTimeout(120000);
  const errors = collectErrors(page);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`${appUrl}?view=editor&theme=gloss&mode=dark&variant=after-dark`);
  await waitSettled(page);
  await expect
    .poll(() =>
      page.evaluate(() => {
        const classes = document.documentElement.classList;
        return classes.contains('mode-dark') && !classes.contains('dark-after-dark') && !classes.contains('dark-pure-black');
      }),
    )
    .toBe(true);
  await expect
    .poll(async () => (await latestSavedAppearance(page))?.darkVariant)
    .toBe('default');
  expect(errors).toEqual([]);
});

// ---------------------------------------------------------------------------
// 2. Live typography application
// ---------------------------------------------------------------------------

test('Typography previews live in Settings, applies every CSS token and persists on save', async ({ page }) => {
  test.setTimeout(150000);
  const errors = collectErrors(page);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`${appUrl}?view=editor&theme=industrial&mode=dark`);
  await waitSettled(page);
  const overlay = await openSettings(page, 'Appearance');
  const uiSelect = overlay.getByLabel('App UI font', { exact: true });
  const editorSelect = overlay.getByLabel('Editor / Note font', { exact: true });
  const monoSelect = overlay.getByLabel('Code / Monospace font', { exact: true });

  await uiSelect.selectOption('faustina');
  await editorSelect.selectOption('fira-code');
  await monoSelect.selectOption('system-mono');

  // Live preview inside Settings (before saving).
  const preview = overlay.getByRole('group', { name: 'Font preview' });
  await expect(preview.locator('strong')).toHaveCSS('font-family', /Faustina/);
  await expect(preview.locator('p')).toHaveCSS('font-family', /Fira Code/);
  await expect(preview.locator('code')).toHaveCSS('font-family', /ui-monospace|SFMono/);
  await expect.poll(async () => (await rootFontToken(page, '--font-sans')).includes('Faustina')).toBe(true);
  await expect.poll(async () => (await rootFontToken(page, '--font-heading')).includes('Faustina')).toBe(true);
  await expect.poll(async () => (await rootFontToken(page, '--font-display')).includes('Faustina')).toBe(true);
  await expect.poll(async () => (await rootFontToken(page, '--font-editor')).includes('Fira Code')).toBe(true);
  await expect.poll(async () => (await rootFontToken(page, '--font-mono')).includes('ui-monospace')).toBe(true);

  await saveSettings(overlay);
  await expect
    .poll(async () => {
      const a = await latestSavedAppearance(page);
      return { uiFont: a?.uiFont, editorFont: a?.editorFont, monoFont: a?.monoFont };
    })
    .toEqual({ uiFont: 'faustina', editorFont: 'fira-code', monoFont: 'system-mono' });
  await expect.poll(async () => (await rootFontToken(page, '--font-display')).includes('Faustina')).toBe(true);

  await overlay.getByRole('button', { name: 'Close settings', exact: true }).click();
  await expect(overlay).toHaveCount(0);

  // Writing and reading follow --font-editor; code resolves --font-mono.
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  const editor = page.locator('[data-region="editor"]');
  await expect(editor.locator('.cm-content')).toContainText('Loose');
  await expect
    .poll(() => editor.locator('.cm-scroller').evaluate((el) => getComputedStyle(el).fontFamily))
    .toContain('Fira Code');
  await expect
    .poll(() => editor.locator('.cm-content').evaluate((el) => getComputedStyle(el).fontFamily))
    .toContain('Fira Code');
  await editor.getByRole('button', { name: 'Read', exact: true }).click();
  await expect(editor.locator('.rich-markdown')).toContainText('Loose');
  await expect
    .poll(() => editor.locator('.markdown-body').evaluate((el) => getComputedStyle(el).fontFamily))
    .toContain('Fira Code');
  const codeFont = await editor.locator('.markdown-body').evaluate((body) => {
    const probe = document.createElement('code');
    probe.textContent = 'const x = 1;';
    body.appendChild(probe);
    const family = getComputedStyle(probe).fontFamily;
    probe.remove();
    return family;
  });
  expect(codeFont).toMatch(/ui-monospace|SFMono|Menlo|Consolas/);
  expect(errors).toEqual([]);
});

// ---------------------------------------------------------------------------
// 3. AI Assistant scrollbar stability
// ---------------------------------------------------------------------------

test('AI Assistant scrollbar keeps scrollbar-gutter stable and identical clientWidth while autoscrolling', async ({ page }) => {
  test.setTimeout(90000);
  const errors = collectErrors(page);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`${studyUrl}?theme=industrial&mode=dark&longchat&holdChat`);
  await page.getByRole('button', { name: 'Open notebook', exact: true }).click();
  const conversation = page.getByRole('combobox', { name: 'Conversation' });
  await expect(conversation.locator('option', { hasText: 'Long study conversation' })).toHaveCount(1);
  await conversation.selectOption('chat-long');
  const viewport = page.locator('.message-scroller__viewport');
  await expect(viewport).toBeVisible();
  const log = page.locator('.message-scroller__content[role="log"]');
  await expect(log).toBeVisible();
  await expect(log).toHaveAttribute('aria-busy', 'false');

  const metrics = await viewport.evaluate((el) => {
    const read = () => {
      const style = getComputedStyle(el);
      return {
        clientWidth: el.clientWidth,
        offsetWidth: el.offsetWidth,
        gutter: style.getPropertyValue('scrollbar-gutter').trim(),
        scrollbarWidth: style.getPropertyValue('scrollbar-width').trim(),
        scrollbarColor: style.getPropertyValue('scrollbar-color').trim(),
      };
    };
    el.removeAttribute('data-autoscrolling');
    const rest = read();
    el.setAttribute('data-autoscrolling', '');
    const autoscrolling = read();
    el.removeAttribute('data-autoscrolling');
    const restored = read();
    el.setAttribute('data-autoscrolling', '');
    const autoscrollingAgain = read();
    el.removeAttribute('data-autoscrolling');

    const findRule = (needle: string): CSSStyleRule | null => {
      const visit = (rules: CSSRuleList | undefined): CSSStyleRule | null => {
        if (!rules) return null;
        for (const rule of Array.from(rules)) {
          const styleRule = rule as CSSStyleRule;
          if (styleRule.selectorText && styleRule.selectorText.includes(needle)) return styleRule;
          const nested = (rule as CSSGroupingRule).cssRules;
          if (nested) {
            const found = visit(nested);
            if (found) return found;
          }
        }
        return null;
      };
      for (const sheet of Array.from(document.styleSheets)) {
        try {
          const found = visit(sheet.cssRules);
          if (found) return found;
        } catch {
          /* cross-origin sheet */
        }
      }
      return null;
    };
    const baseScrollbar = findRule('.message-scroller__viewport::-webkit-scrollbar');
    const autoThumb = findRule('.message-scroller__viewport[data-autoscrolling]::-webkit-scrollbar-thumb');
    const autoScrollbar = findRule('.message-scroller__viewport[data-autoscrolling]::-webkit-scrollbar');
    return {
      rest,
      autoscrolling,
      restored,
      autoscrollingAgain,
      autoThumbBackground: autoThumb?.style.background ?? autoThumb?.style.backgroundColor ?? '',
      autoScrollbarWidth: autoScrollbar?.style.width || autoScrollbar?.style.getPropertyValue('width') || '',
      baseScrollbarWidth: baseScrollbar?.style.width || baseScrollbar?.style.getPropertyValue('width') || '',
    };
  });

  expect(metrics.rest.gutter).toBe('stable');
  expect(metrics.autoscrolling.gutter).toBe('stable');
  expect(metrics.rest.clientWidth).toBe(metrics.autoscrolling.clientWidth);
  expect(metrics.rest.clientWidth).toBe(metrics.restored.clientWidth);
  expect(metrics.autoscrolling.clientWidth).toBe(metrics.autoscrollingAgain.clientWidth);
  expect(metrics.rest.offsetWidth).toBe(metrics.autoscrolling.offsetWidth);
  expect(metrics.autoscrolling.scrollbarColor).not.toBe(metrics.rest.scrollbarColor);
  expect(metrics.autoscrolling.scrollbarColor).toMatch(/transparent|rgba\(0,\s*0,\s*0,\s*0\)/);
  expect(metrics.baseScrollbarWidth).toBe('6px');
  expect(metrics.autoScrollbarWidth).toBe('');
  expect(metrics.autoThumbBackground).toContain('transparent');
  expect(errors).toEqual([]);
});

// ---------------------------------------------------------------------------
// 4. VaultBranchedTree rail termination
// ---------------------------------------------------------------------------

test('Vault tree rails terminate flush with the last curve and never overhang', async ({ page }) => {
  test.setTimeout(120000);
  const errors = collectErrors(page);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`${appUrl}?theme=gloss&mode=dark&view=editor`);
  await waitSettled(page);
  const tree = page.locator('.vault-branched');
  await expect(tree).toBeVisible({ timeout: 45000 });

  const researchFolder = tree.locator('.vb-folder[data-folder-path="Research"]');
  await expect(researchFolder).toBeVisible();
  if ((await researchFolder.getAttribute('aria-expanded')) !== 'true') {
    await researchFolder.click();
    await expect(researchFolder).toHaveAttribute('aria-expanded', 'true');
  }
  const researchNote = tree.locator('[data-note-path="/vault/Research/Field notes.md"]');
  await expect(researchNote).toBeVisible();
  await researchNote.click();
  await expect(researchNote).toHaveAttribute('data-active', '');

  const measureTree = () =>
    page.evaluate(() => {
      const root = document.querySelector<HTMLElement>('.vault-branched');
      if (!root) return null;
      const markers = Array.from(root.querySelectorAll<HTMLElement>('.vb-marker'));
      const groups = Array.from(root.querySelectorAll<HTMLElement>('.vb-group')).map((group) => {
        const groupRect = group.getBoundingClientRect();
        const rows = Array.from(group.querySelectorAll<HTMLElement>(':scope > .vb-node > .vb-row')).filter(
          (row) => row.getBoundingClientRect().height > 1,
        );
        const lastRow = rows[rows.length - 1];
        if (!lastRow) return { rows: 0, limit: 0, maxStem: 0, baseStem: null as number | null };
        const lastRect = lastRow.getBoundingClientRect();
        const lastCenter = lastRect.top - groupRect.top + lastRect.height / 2;
        const radius = 7;
        const limit = Math.max(0, lastCenter - radius);
        const svg = group.querySelector<SVGElement>(':scope > .vb-lines');
        let maxStem = 0;
        let baseStem: number | null = null;
        for (const path of Array.from(svg?.querySelectorAll<SVGPathElement>('path') ?? [])) {
          const d = path.getAttribute('d') ?? '';
          const match = /^M\s+3(?:\.0+)?\s+0\s+V\s+(-?[\d.]+)/.exec(d);
          if (!match) continue;
          const value = Number(match[1]);
          maxStem = Math.max(maxStem, value);
          if (path.classList.contains('vb-base')) baseStem = value;
        }
        return { rows: rows.length, limit, maxStem, baseStem };
      });
      return {
        markerCount: markers.length,
        markerOverhang: markers
          .filter((marker) => Number(getComputedStyle(marker).opacity) > 0.01)
          .map((marker) => marker.getBoundingClientRect().bottom),
        rowHeights: Array.from(root.querySelectorAll<HTMLElement>('.vb-row')).map(
          (row) => row.getBoundingClientRect().height,
        ),
        groups,
      };
    });

  await page.waitForTimeout(480);
  const first = await measureTree();
  expect(first).not.toBeNull();
  expect(first!.markerCount).toBe(0);
  expect(first!.markerOverhang).toEqual([]);
  const visibleGroups = first!.groups.filter((group) => group.rows > 0);
  expect(visibleGroups.length).toBeGreaterThan(0);
  for (const group of visibleGroups) {
    expect(group.maxStem, 'vertical stem stays above the last curve').toBeLessThanOrEqual(group.limit + 0.1);
    if (group.limit > 0) {
      expect(group.baseStem, 'base stem is rendered flush to the last curve').not.toBeNull();
      expect(Math.abs((group.baseStem ?? -999) - group.limit)).toBeLessThanOrEqual(0.6);
    }
  }

  // Collapse / expand Research: the 300ms grid transition must settle cleanly.
  await researchFolder.click();
  await expect(researchFolder).toHaveAttribute('aria-expanded', 'false');
  await page.waitForTimeout(380);
  await researchFolder.click();
  await expect(researchFolder).toHaveAttribute('aria-expanded', 'true');
  await page.waitForTimeout(480);
  const second = await measureTree();
  expect(second).not.toBeNull();
  expect(second!.markerCount).toBe(0);
  for (const group of second!.groups.filter((entry) => entry.rows > 0)) {
    expect(group.maxStem).toBeLessThanOrEqual(group.limit + 0.1);
    if (group.limit > 0) {
      expect(group.baseStem).not.toBeNull();
      expect(Math.abs((group.baseStem ?? -999) - group.limit)).toBeLessThanOrEqual(0.6);
    }
  }
  expect(errors).toEqual([]);
});

// ---------------------------------------------------------------------------
// 5. 3D brain geometry: folder/topic tracts, spacing, hub offsets, exposure
// ---------------------------------------------------------------------------

test('Brain geometry includes folder/topic tracts, spacious small-vault nodes, offset hubs and anti-whiteout exposure', async ({ page }) => {
  test.setTimeout(120000);
  const errors = collectErrors(page);
  await page.goto(geometryUrl);
  await expect(page.locator('#root')).toBeAttached();

  const result = await page.evaluate(async () => {
    const mod = await import('/src/components/graph/brainGeometry.ts');
    const scaffold = mod.generateBrainScaffold();

    // ---- A. Synaptic tracts include wiki + contains + topic edges ----
    const tractNodes: any[] = [];
    for (let f = 0; f < 4; f += 1) {
      for (let n = 0; n < 10; n += 1) {
        tractNodes.push({
          id: `F${f}/Note ${n}.md`,
          title: `F${f} Note ${n}`,
          kind: 'note',
          exists: true,
          linksCount: 2,
        });
      }
      tractNodes.push({
        id: `folder:F${f}`,
        title: `📁 F${f}`,
        kind: 'folder',
        folderPath: `F${f}`,
        exists: true,
        linksCount: 10,
      });
    }
    tractNodes.push(
      { id: 'topic:alpha', title: '@alpha', kind: 'topic', tag: 'alpha', exists: true, linksCount: 4 },
      { id: 'topic:beta', title: '@beta', kind: 'topic', tag: 'beta', exists: true, linksCount: 4 },
    );
    const tractLinks: any[] = [];
    for (let i = 0; i < 40; i += 1) {
      const target = (i * 7 + 3) % 40;
      if (target === i) continue;
      tractLinks.push({ source: tractNodes[i].id, target: tractNodes[target].id, kind: 'link' });
    }
    for (let f = 0; f < 4; f += 1) {
      const folderId = `folder:F${f}`;
      for (let n = 0; n < 10; n += 1) {
        const link: any = { source: folderId, target: `F${f}/Note ${n}.md` };
        // One contains edge omits `kind` to exercise folder-endpoint inference.
        if (!(f === 0 && n === 0)) link.kind = 'contains';
        tractLinks.push(link);
      }
    }
    for (let t = 0; t < 2; t += 1) {
      const topicId = `topic:${t === 0 ? 'alpha' : 'beta'}`;
      for (let i = 0; i < 4; i += 1) {
        const link: any = { source: topicId, target: tractNodes[t * 20 + i].id };
        // One topic edge omits `kind` to exercise topic-endpoint inference.
        if (!(t === 0 && i === 0)) link.kind = 'topic';
        tractLinks.push(link);
      }
    }
    const tractPlacement = mod.placeNotesInBrain(tractNodes, tractLinks, {
      nodeColor: '#38BDF8',
      scaffold,
    });
    const tracts = mod.buildSynapticTracts(tractPlacement, tractLinks, {
      maxTracts: 24,
      segments: 4,
    });
    const nearestIndex = (x: number, y: number, z: number) => {
      let best = -1;
      let bestD = Infinity;
      for (let i = 0; i < tractPlacement.count; i += 1) {
        const d = Math.hypot(
          tractPlacement.positions[i * 3] - x,
          tractPlacement.positions[i * 3 + 1] - y,
          tractPlacement.positions[i * 3 + 2] - z,
        );
        if (d < bestD) {
          bestD = d;
          best = i;
        }
      }
      return { index: best, distance: bestD };
    };
    const tractStats: Record<string, { count: number; intensities: number[]; colors: number[][] }> = {
      wiki: { count: 0, intensities: [], colors: [] },
      contains: { count: 0, intensities: [], colors: [] },
      topic: { count: 0, intensities: [], colors: [] },
    };
    for (let t = 0; t < tracts.pulseCount; t += 1) {
      const s = nearestIndex(
        tracts.pulseStarts[t * 3],
        tracts.pulseStarts[t * 3 + 1],
        tracts.pulseStarts[t * 3 + 2],
      );
      const e = nearestIndex(
        tracts.pulseEnds[t * 3],
        tracts.pulseEnds[t * 3 + 1],
        tracts.pulseEnds[t * 3 + 2],
      );
      if (s.index < 0 || e.index < 0 || s.distance > 0.01 || e.distance > 0.01) continue;
      const kA = tractPlacement.kinds[s.index];
      const kB = tractPlacement.kinds[e.index];
      const kind = kA === 'folder' || kB === 'folder' ? 'contains' : kA === 'topic' || kB === 'topic' ? 'topic' : 'wiki';
      tractStats[kind].count += 1;
      tractStats[kind].intensities.push(tracts.pulseIntensities[t]);
      tractStats[kind].colors.push([
        tracts.pulseColors[t * 3],
        tracts.pulseColors[t * 3 + 1],
        tracts.pulseColors[t * 3 + 2],
      ]);
    }

    // ---- B. Small-vault spacing + hub offsets ----
    const spacingNodes: any[] = [];
    const spacingLinks: any[] = [];
    for (let f = 0; f < 5; f += 1) {
      for (let n = 0; n < 12; n += 1) {
        const id = `D${f}/N${n}.md`;
        spacingNodes.push({ id, title: `N${n}`, kind: 'note', exists: true, linksCount: 1 });
        spacingLinks.push({ source: `folder:D${f}`, target: id, kind: 'contains' });
      }
      spacingNodes.push({
        id: `folder:D${f}`,
        title: `📁 D${f}`,
        kind: 'folder',
        folderPath: `D${f}`,
        exists: true,
        linksCount: 12,
      });
    }
    for (let t = 0; t < 3; t += 1) {
      spacingNodes.push({
        id: `topic:t${t}`,
        title: `@t${t}`,
        kind: 'topic',
        tag: `t${t}`,
        exists: true,
        linksCount: 5,
      });
      for (let i = 0; i < 5; i += 1) {
        spacingLinks.push({ source: `topic:t${t}`, target: `D${t}/N${i}.md`, kind: 'topic' });
      }
    }
    const spacingPlacement = mod.placeNotesInBrain(spacingNodes, spacingLinks, {
      nodeColor: '#38BDF8',
      scaffold,
    });
    const minSep = Math.max(
      0.08,
      Math.min(0.42, 0.42 / Math.cbrt(Math.max(1, spacingPlacement.count / 12))),
    );
    const noteIndices: number[] = [];
    const hubIndices: number[] = [];
    for (let i = 0; i < spacingPlacement.count; i += 1) {
      if (spacingPlacement.kinds[i] === 'folder' || spacingPlacement.kinds[i] === 'topic') hubIndices.push(i);
      else noteIndices.push(i);
    }
    const posOf = (i: number) => [
      spacingPlacement.positions[i * 3],
      spacingPlacement.positions[i * 3 + 1],
      spacingPlacement.positions[i * 3 + 2],
    ];
    const dist3 = (a: number[], b: number[]) => Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]);
    let minNoteDistance = Infinity;
    for (let a = 0; a < noteIndices.length; a += 1) {
      const pa = posOf(noteIndices[a]);
      for (let b = a + 1; b < noteIndices.length; b += 1) {
        const d = dist3(pa, posOf(noteIndices[b]));
        if (d < minNoteDistance) minNoteDistance = d;
      }
    }
    let minHubToNote = Infinity;
    for (const hub of hubIndices) {
      const ph = posOf(hub);
      for (const note of noteIndices) {
        const d = dist3(ph, posOf(note));
        if (d < minHubToNote) minHubToNote = d;
      }
    }
    let boundsValid = true;
    let fissureValid = true;
    for (let i = 0; i < spacingPlacement.count; i += 1) {
      const x = spacingPlacement.positions[i * 3];
      const y = spacingPlacement.positions[i * 3 + 1];
      const z = spacingPlacement.positions[i * 3 + 2];
      if (x < -1.121 || x > 1.121 || y < -1.361 || y > 0.981 || z < -1.281 || z > 1.281) boundsValid = false;
      if (Math.abs(x) < scaffold.fissureWidth - 1e-6) fissureValid = false;
    }

    // Single-note folder + topic hubs must each sit >= 0.18 units from the note.
    const singleNoteNodes = [
      { id: 'Solo/Only.md', title: 'Only', kind: 'note', exists: true, linksCount: 2 },
      { id: 'folder:Solo', title: '📁 Solo', kind: 'folder', folderPath: 'Solo', exists: true, linksCount: 1 },
      { id: 'topic:solo', title: '@solo', kind: 'topic', tag: 'solo', exists: true, linksCount: 1 },
    ];
    const singleNoteLinks = [
      { source: 'folder:Solo', target: 'Solo/Only.md', kind: 'contains' },
      { source: 'topic:solo', target: 'Solo/Only.md', kind: 'topic' },
    ];
    const singlePlacement = mod.placeNotesInBrain(singleNoteNodes, singleNoteLinks, {
      nodeColor: '#38BDF8',
      scaffold,
    });
    const singlePos = (id: string) => {
      const i = singlePlacement.indexById.get(id)!;
      return [
        singlePlacement.positions[i * 3],
        singlePlacement.positions[i * 3 + 1],
        singlePlacement.positions[i * 3 + 2],
      ];
    };
    const onlyPos = singlePos('Solo/Only.md');
    const folderPos = singlePos('folder:Solo');
    const topicPos = singlePos('topic:solo');

    // ---- C. Exposure model ----
    const smallExposure = mod.computeBrainExposure(5, true);
    const hugeExposure = mod.computeBrainExposure(1_000_000, true);
    const offExposure = mod.computeBrainExposure(100, false);
    const hugePointSize = mod.computeBrainPointSize(1_000_000);

    return {
      tracts: {
        tractCount: tracts.tractCount,
        stats: Object.fromEntries(
          Object.entries(tractStats).map(([kind, entry]) => [
            kind,
            {
              count: entry.count,
              minIntensity: entry.intensities.length ? Math.min(...entry.intensities) : 0,
              maxIntensity: entry.intensities.length ? Math.max(...entry.intensities) : 0,
              avgIntensity: entry.intensities.length
                ? entry.intensities.reduce((sum, value) => sum + value, 0) / entry.intensities.length
                : 0,
              avgColor: entry.colors.length
                ? [0, 1, 2].map(
                    (channel) =>
                      entry.colors.reduce((sum, color) => sum + color[channel], 0) / entry.colors.length,
                  )
                : [0, 0, 0],
            },
          ]),
        ),
      },
      spacing: {
        count: spacingPlacement.count,
        minSep,
        minNoteDistance,
        minHubToNote,
        boundsValid,
        fissureValid,
        singleFolderDistance: dist3(folderPos, onlyPos),
        singleTopicDistance: dist3(topicPos, onlyPos),
        singleHubDistance: dist3(folderPos, topicPos),
        singleFissureValid:
          Math.abs(folderPos[0]) >= scaffold.fissureWidth - 1e-6 &&
          Math.abs(topicPos[0]) >= scaffold.fissureWidth - 1e-6,
      },
      exposure: {
        small: smallExposure,
        huge: hugeExposure,
        off: offExposure,
        hugePointSize,
      },
    };
  });

  // Tracts: folder (contains) and topic edges are included with their tints.
  expect(result.tracts.tractCount).toBe(24);
  const wiki = result.tracts.stats.wiki;
  const contains = result.tracts.stats.contains;
  const topic = result.tracts.stats.topic;
  expect(contains.count).toBeGreaterThan(0);
  expect(topic.count).toBeGreaterThan(0);
  expect(wiki.count).toBeGreaterThan(0);
  expect(contains.avgColor[2]).toBeGreaterThan(0.9); // violet/indigo blue
  expect(contains.avgColor[0]).toBeGreaterThan(0.5);
  expect(topic.avgColor[1]).toBeGreaterThan(0.75); // emerald/cyan green
  expect(topic.avgColor[2]).toBeGreaterThan(0.7);
  expect(contains.avgIntensity).toBeGreaterThanOrEqual(0.49);
  expect(contains.avgIntensity).toBeLessThanOrEqual(0.55);
  expect(topic.avgIntensity).toBeGreaterThanOrEqual(0.55);
  expect(topic.avgIntensity).toBeLessThanOrEqual(0.61);
  expect(wiki.avgIntensity).toBeGreaterThanOrEqual(0.46);
  expect(wiki.avgIntensity).toBeLessThanOrEqual(0.5);

  // Spacing: small vault satisfies minSep; hubs stay distinct and clamped.
  expect(result.spacing.boundsValid).toBe(true);
  expect(result.spacing.fissureValid).toBe(true);
  expect(result.spacing.minNoteDistance).toBeGreaterThanOrEqual(result.spacing.minSep - 0.005);
  expect(result.spacing.minHubToNote).toBeGreaterThanOrEqual(0.18);
  expect(result.spacing.singleFolderDistance).toBeGreaterThanOrEqual(0.18);
  expect(result.spacing.singleTopicDistance).toBeGreaterThanOrEqual(0.18);
  expect(result.spacing.singleHubDistance).toBeGreaterThanOrEqual(0.1);
  expect(result.spacing.singleFissureValid).toBe(true);

  // Exposure: small vault lush, 1M notes anti-whiteout, bioluminescence off = no bloom.
  expect(result.exposure.small.densityLog).toBe(0);
  expect(result.exposure.small.energyScale).toBeCloseTo(1, 5);
  expect(result.exposure.small.whiteHot).toBeCloseTo(0.48, 5);
  expect(result.exposure.small.bloomStrength).toBeCloseTo(0.82, 5);
  expect(result.exposure.huge.densityLog).toBeCloseTo(1, 5);
  expect(result.exposure.huge.energyScale).toBeLessThanOrEqual(0.12);
  expect(result.exposure.huge.whiteHot).toBeLessThanOrEqual(0.12);
  expect(result.exposure.huge.bloomStrength).toBeLessThanOrEqual(0.35);
  expect(result.exposure.huge.hdrPeak).toBeLessThanOrEqual(1.4);
  expect(result.exposure.huge.bloomRadius).toBeLessThanOrEqual(0.37);
  expect(result.exposure.huge.toneMappingExposure).toBeLessThanOrEqual(0.79);
  expect(result.exposure.off.bloomStrength).toBe(0);
  expect(result.exposure.hugePointSize).toBeGreaterThanOrEqual(1.15);
  expect(result.exposure.hugePointSize).toBeLessThanOrEqual(10.5);
  expect(errors).toEqual([]);
});

// ---------------------------------------------------------------------------
// 6. Settings -> Graph -> Bioluminescence drives Regular 3D and Brain
// ---------------------------------------------------------------------------

const openGraphSettings = async (page: Page) => {
  const overlay = await openSettings(page, 'Graph');
  return overlay;
};

const rowByText = (overlay: ReturnType<Page['locator']>, text: string) =>
  overlay.locator('.settings-field-row').filter({ hasText: text });

test('Settings -> Graph -> Bioluminescence persists and works in Regular 3D and 3D Brain', async ({ page }) => {
  test.setTimeout(180000);
  const errors = collectErrors(page);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.addInitScript(() => {
    try {
      localStorage.setItem('prism_graph_mode', '3d');
      localStorage.setItem('prism_graph_folders', 'true');
      localStorage.setItem('prism_graph_topics', 'true');
    } catch {
      /* ignore */
    }
  });
  await page.goto(`${appUrl}?view=graph&theme=industrial&mode=dark&graph3d=regular`);
  await waitSettled(page);
  const regularCanvas = page.locator('[data-region="graph"] .graph-canvas');
  await expect(regularCanvas).toBeVisible({ timeout: 30000 });
  await expect(regularCanvas.locator('canvas').first()).toBeVisible({ timeout: 15000 });
  await expect(regularCanvas).toHaveAttribute('data-bioluminescence', 'true');

  // Toggle off in Regular 3D.
  let overlay = await openGraphSettings(page);
  const bioRow = rowByText(overlay, 'Bioluminescence');
  await expect(bioRow).toBeVisible();
  await expect(bioRow.getByText('Subtle bloom and luminous glow in Regular 3D and Brain graphs.', { exact: true })).toBeVisible();
  const bioSwitch = bioRow.getByRole('switch', { name: 'Bioluminescence', exact: true });
  await expect(bioSwitch).toHaveAttribute('aria-checked', 'true');
  await bioSwitch.click();
  await expect(bioSwitch).toHaveAttribute('aria-checked', 'false');
  await overlay.getByRole('button', { name: 'Apply & Close', exact: true }).click();
  await expect(overlay).toHaveCount(0, { timeout: 10000 });
  await expect(regularCanvas).toHaveAttribute('data-bioluminescence', 'false');
  await expect(regularCanvas.locator('canvas').first()).toBeVisible();
  await page.waitForTimeout(500);
  expect((await latestSavedAppearance(page))?.graphBioluminescence).toBe(false);

  // Switch to Brain 3D with bioluminescence still off.
  overlay = await openGraphSettings(page);
  const styleRow = rowByText(overlay, '3D Graph Style');
  await styleRow.getByRole('button', { name: 'Brain', exact: true }).click();
  await overlay.getByRole('button', { name: 'Apply & Close', exact: true }).click();
  await expect(overlay).toHaveCount(0, { timeout: 10000 });
  const brainHost = page.locator('[data-brain-graph]');
  await expect(brainHost).toBeVisible({ timeout: 30000 });
  await expect(brainHost).toHaveAttribute('data-bioluminescence', 'false');
  await expect(brainHost.locator('canvas')).toBeVisible({ timeout: 15000 });
  await page.waitForTimeout(500);

  // Toggle bioluminescence back on for Brain 3D.
  overlay = await openGraphSettings(page);
  const brainBioSwitch = rowByText(overlay, 'Bioluminescence').getByRole('switch', {
    name: 'Bioluminescence',
    exact: true,
  });
  await expect(brainBioSwitch).toHaveAttribute('aria-checked', 'false');
  await brainBioSwitch.click();
  await expect(brainBioSwitch).toHaveAttribute('aria-checked', 'true');
  await overlay.getByRole('button', { name: 'Apply & Close', exact: true }).click();
  await expect(overlay).toHaveCount(0, { timeout: 10000 });
  await expect(brainHost).toHaveAttribute('data-bioluminescence', 'true');
  await expect(brainHost.locator('canvas')).toBeVisible();
  await page.waitForTimeout(600);
  expect((await latestSavedAppearance(page))?.graphBioluminescence).toBe(true);
  const brainSaved = await latestSavedAppearance(page);
  expect(brainSaved).toMatchObject({ graph3dStyle: 'brain', graphBioluminescence: true });

  // Back to Regular 3D with bioluminescence on: still mounts cleanly.
  overlay = await openGraphSettings(page);
  await rowByText(overlay, '3D Graph Style')
    .getByRole('button', { name: 'Regular', exact: true })
    .click();
  await overlay.getByRole('button', { name: 'Apply & Close', exact: true }).click();
  await expect(overlay).toHaveCount(0, { timeout: 10000 });
  await expect(regularCanvas).toBeVisible({ timeout: 30000 });
  await expect(regularCanvas).toHaveAttribute('data-bioluminescence', 'true');
  await expect(regularCanvas.locator('canvas').first()).toBeVisible();
  await page.waitForTimeout(600);
  expect(errors).toEqual([]);
});

// ---------------------------------------------------------------------------
// 7. Regular 3D bloom background stays deep dark (no OutputPass double-gamma)
// ---------------------------------------------------------------------------

const pixelLuminance = (rgb: number[]) => 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];

const openRegular3DGraph = async (page: Page, variant?: 'pure-black') => {
  const variantParam = variant ? `&variant=${variant}` : '';
  await page.goto(`${appUrl}?view=graph&theme=industrial&mode=dark${variantParam}&graph3d=regular&graphbackdrop=none`);
  await waitSettled(page);
  const canvasHost = page.locator('[data-region="graph"] .graph-canvas');
  await expect(canvasHost).toBeVisible({ timeout: 30000 });
  await expect(canvasHost).toHaveAttribute('data-bioluminescence', 'true');
  await expect(canvasHost.locator('canvas').first()).toBeVisible({ timeout: 15000 });
};

const sampleRegular3DCanvas = async (page: Page) => {
  const canvas = page.locator('[data-region="graph"] .graph-canvas canvas').first();
  await page.waitForTimeout(1500);
  const png = await canvas.screenshot();
  return page.evaluate(async (data) => {
    const img = new Image();
    img.src = `data:image/png;base64,${data}`;
    await img.decode();
    const surface = document.createElement('canvas');
    surface.width = img.width;
    surface.height = img.height;
    const ctx = surface.getContext('2d')!;
    ctx.drawImage(img, 0, 0);
    const inset = 12;
    const corners = [
      { x: inset, y: inset },
      { x: img.width - 1 - inset, y: inset },
      { x: inset, y: img.height - 1 - inset },
      { x: img.width - 1 - inset, y: img.height - 1 - inset },
    ].map(({ x, y }) => ({
      x,
      y,
      rgb: Array.from(ctx.getImageData(x, y, 1, 1).data).slice(0, 3),
    }));
    const pixels = ctx.getImageData(0, 0, img.width, img.height).data;
    let maxChannel = 0;
    for (let i = 0; i < pixels.length; i += 4) {
      const channelMax = Math.max(pixels[i], pixels[i + 1], pixels[i + 2]);
      if (channelMax > maxChannel) maxChannel = channelMax;
    }
    return { corners, maxChannel };
  }, png.toString('base64'));
};

test('Regular 3D bloom keeps Industrial Dark canvas deep (no grey washout) and Pure Black near #000000', async ({ page }) => {
  test.setTimeout(150000);
  const errors = collectErrors(page);
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.addInitScript(() => {
    try {
      localStorage.setItem('prism_graph_mode', '3d');
      localStorage.setItem('prism_graph_folders', 'true');
      localStorage.setItem('prism_graph_topics', 'true');
    } catch {
      /* ignore */
    }
  });

  await openRegular3DGraph(page);
  const industrial = await sampleRegular3DCanvas(page);
  expect(industrial.maxChannel, 'graph nodes and bloom render on the canvas').toBeGreaterThan(120);
  const industrialBackground = [...industrial.corners].sort(
    (a, b) => pixelLuminance(a.rgb) - pixelLuminance(b.rgb),
  );
  for (const corner of industrialBackground.slice(0, 3)) {
    expect(
      pixelLuminance(corner.rgb),
      `industrial dark corner (${corner.x},${corner.y}) = ${corner.rgb.join(',')} stays deep dark`,
    ).toBeLessThan(30);
  }

  await openRegular3DGraph(page, 'pure-black');
  const pureBlack = await sampleRegular3DCanvas(page);
  expect(pureBlack.maxChannel, 'graph nodes and bloom render on the canvas').toBeGreaterThan(120);
  const pureBlackBackground = [...pureBlack.corners].sort(
    (a, b) => pixelLuminance(a.rgb) - pixelLuminance(b.rgb),
  );
  for (const corner of pureBlackBackground.slice(0, 3)) {
    expect(
      Math.max(...corner.rgb),
      `pure black corner (${corner.x},${corner.y}) = ${corner.rgb.join(',')} stays near #000000`,
    ).toBeLessThanOrEqual(6);
    expect(pixelLuminance(corner.rgb)).toBeLessThanOrEqual(4);
  }
  expect(errors).toEqual([]);
});
