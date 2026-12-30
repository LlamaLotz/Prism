import { test, expect, type Page } from "@playwright/test";
import { waitForAppRevealed } from './helpers/appRevealed';
test.setTimeout(90000);
const boot = async (
  page: Page,
  content = "# Research\n\nA **bold** idea.\n\n- [ ] Check evidence\n",
) => {
  await page.goto("/tests/notebook/app-harness.html?view=editor&research");
  await expect(page.locator(".sidebar")).toBeVisible({ timeout: 45000 });
  await waitForAppRevealed(page);
  await page.evaluate((text) => {
    (window as any).fixtureNoteContents["/vault/Loose.md"] = text;
  }, content);
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  await expect(
    page.locator('[data-region="editor"] .cm-content'),
  ).toContainText(content.split("\n")[0].replace(/^#+\s*/, ""));
};
test("source/read preserve edits and undo; properties use the editor save path", async ({
  page,
}) => {
  const errors: string[] = [];
  page.on("pageerror", (e) => errors.push(e.message));
  await boot(page);
  const editor = page.locator('[data-region="editor"]');
  await expect(
    editor.getByRole("button", { name: "Source", exact: true }),
  ).toHaveAttribute("aria-pressed", "true");
  const cm = editor.locator(".cm-content");
  await cm.fill("# Research\n\nChanged content.");
  await editor.getByRole("button", { name: "Read", exact: true }).click();
  await expect(editor.locator(".rich-markdown")).toContainText(
    "Changed content.",
  );
  await editor.getByRole("button", { name: "Source", exact: true }).click();
  // `fill` on CodeMirror can land as one history group or as select-all +
  // insert (two groups) depending on timing. Undo until the original text is
  // back instead of assuming a fixed number of steps.
  for (let i = 0; i < 3; i++) {
    if ((await cm.innerText()).includes("Check evidence")) break;
    await cm.press("Control+z");
  }
  await expect(cm).toContainText("Check evidence");
  await editor.locator(".note-properties summary").click();
  await editor.getByLabel("Tags", { exact: true }).fill("science\nதமிழ்");
  await editor.getByLabel("Status", { exact: true }).click();
  await expect(cm).toContainText("science");
  await expect
    .poll(() =>
      page.evaluate(
        () => (window as any).fixtureNoteContents["/vault/Loose.md"],
      ),
    )
    .toContain("science");
  await editor.getByRole("button", { name: "Source", exact: true }).click();
  await cm.press("Control+z");
  await expect(cm).not.toContainText("tags:");
  expect(errors).toEqual([]);
});
test("read renders tables, nested lists, literal code and safe note embeds", async ({
  page,
}) => {
  await boot(
    page,
    "# Research\n\n| A | B |\n| - | - |\n| 1 | 2 |\n\n- Outer\n  - Inner\n\n```txt\n[[Literal]]\n```\n\n[[Loose]]\n\n![[Loose]]\n\n![remote](https://example.invalid/image.png)\n",
  );
  const editor = page.locator('[data-region="editor"]');
  await editor.getByRole("button", { name: "Read", exact: true }).click();
  await expect(editor.locator("table")).toHaveCount(2);
  await expect(editor.locator("pre").first()).toContainText("[[Literal]]");
  await expect(editor.locator("ul ul").first()).toContainText("Inner");
  await expect(editor.locator(".embedded-note")).toHaveCount(1);
  await expect(
    editor.getByRole("button", { name: "Load remote media: remote" }).first(),
  ).toBeVisible();
  await editor.locator(".note-link-trigger").first().focus();
  await expect(
    page.getByRole("group", { name: "Preview of Loose" }).first(),
  ).toContainText("Research");
});
test("PDF point comments save, reopen, rotate and insert a durable quote link", async ({
  page,
}) => {
  const errors: string[] = [];
  page.on("pageerror", (e) => errors.push(e.message));
  await boot(page);
  await page.evaluate(() =>
    window.dispatchEvent(new CustomEvent("prism-open-pdf", { detail: {} })),
  );
  const reader = page.getByRole("region", { name: "PDF reader" });
  await expect(reader.locator(".textLayer").first()).toContainText(
    "Research evidence",
    { timeout: 15000 },
  );
  await reader
    .getByRole("button", { name: "Annotation tools", exact: true })
    .click();
  await reader
    .getByRole("button", { name: "Add point comment", exact: true })
    .click();
  await reader
    .locator('[data-pdf-page="1"]')
    .click({ position: { x: 100, y: 150 } });
  await reader.getByLabel("Comment on page 1").fill("Useful evidence");
  await reader
    .getByRole("button", { name: "Save annotations", exact: true })
    .click();
  await expect(reader.getByRole("status")).toHaveText("Saved");
  await reader.getByRole("button", { name: "Rotate", exact: true }).click();
  await expect(reader.locator(".pdf-comment-dot")).toHaveCount(1);
  await reader.getByRole("button", { name: "Insert quote into note" }).click();
  await reader.getByRole("button", { name: "Close PDF", exact: true }).click();
  await page.getByRole("button", { name: "Source", exact: true }).click();
  await expect(page.locator(".cm-content")).toContainText("prism-pdf:");
  await page.evaluate(() =>
    window.dispatchEvent(
      new CustomEvent("prism-open-pdf", {
        detail: { documentId: "a".repeat(64), page: 1 },
      }),
    ),
  );
  await expect(page.getByLabel("Comment on page 1")).toHaveValue(
    "Useful evidence",
  );
  expect(errors).toEqual([]);
});
test("PDF highlights capture text; save conflicts retain the draft", async ({
  page,
}) => {
  await boot(page);
  await page.evaluate(() =>
    window.dispatchEvent(new CustomEvent("prism-open-pdf", { detail: {} })),
  );
  const reader = page.getByRole("region", { name: "PDF reader" });
  const layer = reader.locator(".textLayer").first();
  await expect(layer).toContainText("Research evidence", { timeout: 15000 });
  await layer.evaluate((el) => {
    const range = document.createRange();
    range.selectNodeContents(el);
    const selection = window.getSelection()!;
    selection.removeAllRanges();
    selection.addRange(range);
    el.dispatchEvent(new MouseEvent("mouseup", { bubbles: true }));
  });
  await reader
    .getByRole("button", { name: "Annotation tools", exact: true })
    .click();
  await reader
    .getByRole("button", { name: "Highlight selection", exact: true })
    .click();
  await expect(reader.locator(".pdf-mark")).not.toHaveCount(0);
  await page.evaluate(() => {
    (window as any).fixtureAnnotationConflict = true;
  });
  await reader
    .getByRole("button", { name: "Save annotations", exact: true })
    .click();
  await expect(reader.getByRole("alert")).toContainText("CONFLICT");
  await expect(reader.getByRole("status")).toHaveText("Save failed");
  await expect(reader.locator(".pdf-mark")).not.toHaveCount(0);
});

const openReader = async (page: Page) => {
  await page.evaluate(() =>
    window.dispatchEvent(
      new CustomEvent("prism-open-pdf", {
        detail: { documentId: "a".repeat(64) },
      }),
    ),
  );
  const reader = page.getByRole("region", { name: "PDF reader" });
  await expect(reader.locator(".textLayer").first()).toContainText(
    "Research evidence",
    { timeout: 15000 },
  );
  return reader;
};
const pointComment = async (page: Page, comment: string) => {
  const reader = page.getByRole("region", { name: "PDF reader" });
  await reader
    .getByRole("button", { name: "Annotation tools", exact: true })
    .click();
  await reader
    .getByRole("button", { name: "Add point comment", exact: true })
    .click();
  await reader
    .locator('[data-pdf-page="1"]')
    .click({ position: { x: 100, y: 150 } });
  await reader.getByLabel("Comment on page 1").fill(comment);
};
const draft = (page: Page) =>
  page.evaluate(() => {
    const key = Object.keys(localStorage).find((k) =>
      k.startsWith("prism_pdf_draft:"),
    );
    return key ? JSON.parse(localStorage.getItem(key)!) : null;
  });

test("PDF find shortcut and compact menus keep every tool reachable", async ({
  page,
}) => {
  await boot(page);
  const reader = await openReader(page);
  const findInput = reader.getByRole("textbox", { name: "Find in PDF" });
  const findToggle = reader.locator(".pdf-find-toggle");
  await expect(findInput).toHaveCount(0);
  await expect(findToggle).toHaveAccessibleName("Find in PDF");
  await expect(findToggle).toHaveAttribute("aria-expanded", "false");

  const rotateButton = reader.getByRole("button", {
    name: "Rotate",
    exact: true,
  });
  const penButton = reader.getByRole("button", {
    name: "Annotation tools",
    exact: true,
  });
  const saveButton = reader.getByRole("button", {
    name: "Save annotations",
    exact: true,
  });
  const closeButton = reader.getByRole("button", {
    name: "Close PDF",
    exact: true,
  });

  // The original Find button opens and closes the field without acting as a
  // second search trigger.
  await findToggle.click();
  await expect(findInput).toBeVisible();
  await expect(findInput).toBeFocused();
  await expect(findToggle).toHaveAccessibleName("Close search");
  await expect(findToggle).toHaveAttribute("aria-expanded", "true");

  // Open state uses the shared user-accent fill.
  const openFill = await findToggle.evaluate(
    (el) => getComputedStyle(el).backgroundColor,
  );
  const accentFill = await page.evaluate(() => {
    const probe = document.createElement("div");
    probe.style.background = "var(--nb-selected-bg)";
    document.body.append(probe);
    const color = getComputedStyle(probe).backgroundColor;
    probe.remove();
    return color;
  });
  expect(openFill).toBe(accentFill);

  // Wide panes keep the search controls inline. The field takes the space the
  // toolbar can spare instead of staying pinned to its old 160px width.
  const searchField = reader.locator(".pdf-find-field");
  const searchAction = reader.getByRole("button", {
    name: "Search PDF",
    exact: true,
  });
  const inlineCluster = reader.locator(".pdf-find-inline");
  await expect(inlineCluster).toBeVisible();
  await expect(reader.locator(".pdf-find-modal")).toHaveCount(0);
  const fieldBox = await searchField.boundingBox();
  const inlineBox = await inlineCluster.boundingBox();
  const inlineRotateBox = await rotateButton.boundingBox();
  const inlineActionBox = await searchAction.boundingBox();
  expect(fieldBox!.x).toBeGreaterThanOrEqual(
    inlineRotateBox!.x + inlineRotateBox!.width,
  );
  expect(inlineActionBox!.x).toBeGreaterThanOrEqual(fieldBox!.x);
  expect(
    inlineActionBox!.x + inlineActionBox!.width,
  ).toBeLessThanOrEqual(fieldBox!.x + fieldBox!.width);
  expect(
    Math.abs(
      inlineActionBox!.y +
        inlineActionBox!.height / 2 -
        (fieldBox!.y + fieldBox!.height / 2),
    ),
  ).toBeLessThan(2);
  await expect(searchAction.locator("svg")).toHaveAttribute(
    "data-icon-name",
    "CornerDownLeft",
  );
  expect(fieldBox!.width).toBeGreaterThan(161);
  expect(fieldBox!.width).toBeLessThanOrEqual(420);
  expect(fieldBox!.x + fieldBox!.width).toBeLessThanOrEqual(
    inlineBox!.x + inlineBox!.width + 0.5,
  );

  // Reflow is allowed, but every toolbar action must stay visible outside the
  // cluster, with no horizontal page overflow.
  for (const button of [
    findToggle,
    penButton,
    saveButton,
    closeButton,
  ]) {
    await expect(button).toBeVisible();
  }
  const clusterBox = await reader.locator(".pdf-find-inline").boundingBox();
  for (const box of await Promise.all(
    [findToggle, penButton, saveButton, closeButton].map((button) =>
      button.boundingBox(),
    ),
  )) {
    const overlaps =
      box!.x < clusterBox!.x + clusterBox!.width &&
      box!.x + box!.width > clusterBox!.x &&
      box!.y < clusterBox!.y + clusterBox!.height &&
      box!.y + box!.height > clusterBox!.y;
    expect(overlaps).toBe(false);
  }
  expect(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= innerWidth,
    ),
  ).toBe(true);

  await findToggle.click();
  await expect(findInput).toHaveCount(0);
  await expect(findToggle).toBeFocused();
  await expect(findToggle).toHaveAccessibleName("Find in PDF");
  await expect(findToggle).toHaveAttribute("aria-expanded", "false");

  // The reader owns the shortcut while it is open; the note search must stay shut.
  await page.keyboard.press("Control+f");
  await expect(findInput).toBeVisible();
  await expect(findInput).toBeFocused();
  await expect(findToggle).toHaveAttribute("aria-expanded", "true");
  await expect(findToggle).toHaveAccessibleName("Close search");
  await expect(
    page.locator('[data-region="editor"]').getByRole("textbox", {
      name: /Find in note/,
    }),
  ).toHaveCount(0);

  // Editable fields keep paste and select-all in the reader-owned menu.
  await findInput.fill("Research");
  await searchAction.click();
  const status = reader.locator(".pdf-find-status");
  await expect(status).toHaveText("1 matching page");
  const pageChip = reader.getByRole("button", {
    name: "Page 1",
    exact: true,
  });
  const resultFieldBox = await searchField.boundingBox();
  const resultActionBox = await searchAction.boundingBox();
  const resultStatusBox = await status.boundingBox();
  const pageChipBox = await pageChip.boundingBox();
  const centerY = (box: { y: number; height: number }) =>
    box.y + box.height / 2;
  const inlineRight = inlineBox!.x + inlineBox!.width;
  // Results take room from the field instead of pushing the cluster out of
  // the toolbar, so the same inline row always fits.
  expect(resultFieldBox!.width).toBeGreaterThanOrEqual(96);
  expect(resultFieldBox!.width).toBeLessThan(fieldBox!.width);
  expect(resultActionBox!.x).toBeGreaterThanOrEqual(resultFieldBox!.x);
  expect(
    resultActionBox!.x + resultActionBox!.width,
  ).toBeLessThanOrEqual(resultFieldBox!.x + resultFieldBox!.width);
  for (const box of [resultStatusBox, pageChipBox]) {
    expect(box!.x).toBeGreaterThanOrEqual(
      resultFieldBox!.x + resultFieldBox!.width,
    );
    expect(box!.x + box!.width).toBeLessThanOrEqual(inlineRight + 0.5);
    expect(
      Math.abs(centerY(box!) - centerY(resultFieldBox!)),
    ).toBeLessThan(2);
  }
  expect(pageChipBox!.x).toBeGreaterThan(
    resultStatusBox!.x + resultStatusBox!.width,
  );

  await findInput.click({ button: "right" });
  const fieldMenu = page.getByRole("group", { name: "PDF actions" });
  await expect(
    fieldMenu.getByRole("button", { name: "Paste", exact: true }),
  ).toBeEnabled();
  await expect(
    fieldMenu.getByRole("button", {
      name: "Highlight selection",
      exact: true,
    }),
  ).toHaveCount(0);
  await fieldMenu.getByRole("button", { name: "Select All", exact: true }).click();
  expect(
    await findInput.evaluate((el) => [
      (el as HTMLInputElement).selectionStart,
      (el as HTMLInputElement).selectionEnd,
    ]),
  ).toEqual([0, "Research".length]);

  await findInput.press("Escape");
  await expect(findInput).toHaveCount(0);
  await expect(findToggle).toBeFocused();
  await expect(findToggle).toHaveAttribute("aria-expanded", "false");
  await expect(findToggle).toHaveAccessibleName("Find in PDF");

  const tools = reader.getByRole("button", {
    name: "Annotation tools",
    exact: true,
  });
  await tools.click();
  await expect(tools).toHaveAttribute("aria-expanded", "true");
  await expect(
    reader.getByRole("button", { name: "Add point comment", exact: true }),
  ).toBeFocused();
  await expect(
    reader.getByRole("button", { name: "Highlight selection", exact: true }),
  ).toBeDisabled();
  await expect(
    reader.getByRole("button", { name: "yellow", exact: true }),
  ).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(tools).toHaveAttribute("aria-expanded", "false");
  await expect(tools).toBeFocused();

  // Rotate sits directly after the zoom controls. The annotations toggle is
  // stacked directly underneath Close at the far right.
  const rotate = reader.getByRole("button", { name: "Rotate", exact: true });
  const close = reader.getByRole("button", { name: "Close PDF", exact: true });
  const annotationToggle = reader.getByRole("button", {
    name: /Annotations \(0\)/,
  });
  await expect(
    reader.getByRole("button", { name: "More options", exact: true }),
  ).toHaveCount(0);
  await expect(annotationToggle).toBeVisible();
  const zoomInBox = await reader
    .getByRole("button", { name: "Zoom in", exact: true })
    .boundingBox();
  const rotateBox = await rotate.boundingBox();
  expect(rotateBox!.x).toBeGreaterThan(zoomInBox!.x);
  expect(Math.abs(rotateBox!.y - zoomInBox!.y)).toBeLessThan(4);
  const closeBox = await close.boundingBox();
  const annotationBox = await annotationToggle.boundingBox();
  // The corner is taller than a single control, but every top-row control
  // must share Close's baseline. Only the annotations toggle sits below it.
  const findBox = await findToggle.boundingBox();
  const toolsBox = await reader
    .getByRole("button", { name: "Annotation tools", exact: true })
    .boundingBox();
  const saveBox = await reader
    .getByRole("button", { name: "Save annotations", exact: true })
    .boundingBox();
  for (const box of [rotateBox, findBox, toolsBox, saveBox]) {
    expect(Math.abs(box!.y - closeBox!.y)).toBeLessThan(2);
  }
  expect(Math.abs(annotationBox!.x - closeBox!.x)).toBeLessThan(2);
  expect(annotationBox!.y).toBeGreaterThan(closeBox!.y + closeBox!.height - 1);
  await expect(annotationToggle).toHaveAttribute("aria-pressed", "true");
  await annotationToggle.click();
  await expect(
    reader.getByRole("complementary", { name: "Annotations" }),
  ).toBeHidden();
  await expect(annotationToggle).toHaveAttribute("aria-pressed", "false");
  await annotationToggle.click();
  await expect(
    reader.getByRole("complementary", { name: "Annotations" }),
  ).toBeVisible();

  for (const name of [
    "Previous page",
    "Next page",
    "Zoom in",
    "Zoom out",
    "Rotate",
    "Find in PDF",
    "Annotation tools",
    "Save annotations",
    "Close PDF",
  ]) {
    const button = reader.getByRole("button", { name, exact: true });
    await expect(button.locator("svg")).toBeVisible();
    await expect(button).toHaveAttribute("title", /\S/);
  }

  const previous = reader.getByRole("button", {
    name: "Previous page",
    exact: true,
  });
  const next = reader.getByRole("button", { name: "Next page", exact: true });
  const pageField = reader.getByRole("spinbutton", { name: "Page", exact: true });
  await expect(previous).toBeDisabled();
  await expect(next).toBeEnabled();
  await next.click();
  await expect(pageField).toHaveValue("2");
  await expect(next).toBeDisabled();
  await previous.click();
  await expect(pageField).toHaveValue("1");
});

test("PDF find adapts to the pane width and floats when the pane is narrow", async ({
  page,
}) => {
  await boot(page);
  const reader = await openReader(page);
  // The research harness opens the AI panel, which would leave the PDF pane
  // only a few pixels wide at 720px. Close it so the reader owns the space a
  // normal narrow window gives it.
  const aiToggle = page.getByRole("button", {
    name: "AI assistant",
    exact: true,
  });
  if ((await aiToggle.getAttribute("aria-pressed")) === "true") {
    await aiToggle.click();
  }
  await expect
    .poll(async () => (await reader.boundingBox())?.width ?? 0)
    .toBeGreaterThan(1000);

  const findToggle = reader.locator(".pdf-find-toggle");
  const findInput = reader.getByRole("textbox", { name: "Find in PDF" });
  const field = reader.locator(".pdf-find-field");
  const inline = reader.locator(".pdf-find-inline");
  const modal = reader.locator(".pdf-find-modal");

  await findToggle.click();
  await expect(inline).toBeVisible();
  await expect(modal).toHaveCount(0);
  const wideBox = (await field.boundingBox())!;
  const wideCluster = (await inline.boundingBox())!;
  expect(wideBox.width).toBeGreaterThan(161);
  expect(wideBox.width).toBeLessThanOrEqual(420);
  expect(wideBox.x + wideBox.width).toBeLessThanOrEqual(
    wideCluster.x + wideCluster.width + 0.5,
  );

  // A 720px app window leaves the PDF pane ~456px wide, below the threshold.
  await page.setViewportSize({ width: 720, height: 900 });
  await expect(modal).toBeVisible();
  await expect(inline).toHaveCount(0);
  await expect(findInput).toBeFocused();
  const narrowBox = (await field.boundingBox())!;
  expect(narrowBox.width).toBeLessThan(wideBox.width);
  expect(narrowBox.width).toBeGreaterThanOrEqual(96);
  await expect(findToggle).toHaveAccessibleName("Close search");

  const shellBox = (await reader.locator(".pdf-pages-shell").boundingBox())!;
  const modalBox = (await modal.boundingBox())!;
  expect(
    shellBox.x + shellBox.width - (modalBox.x + modalBox.width),
  ).toBeGreaterThanOrEqual(4);
  expect(
    shellBox.x + shellBox.width - (modalBox.x + modalBox.width),
  ).toBeLessThanOrEqual(10);
  expect(modalBox.y - shellBox.y).toBeGreaterThanOrEqual(4);
  expect(modalBox.y - shellBox.y).toBeLessThanOrEqual(10);

  // Widening the pane brings the same controls back inline with focus intact.
  await page.setViewportSize({ width: 1440, height: 960 });
  await expect(inline).toBeVisible();
  await expect(modal).toHaveCount(0);
  await expect(findInput).toBeFocused();

  await findInput.press("Escape");
  await expect(findToggle).toBeFocused();
  await expect(findToggle).toHaveAttribute("aria-expanded", "false");
  expect(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= innerWidth,
    ),
  ).toBe(true);
});

test("PDF context menu selects and copies PDF text only, then pastes into fields", async ({
  page,
}) => {
  await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
  await boot(page);
  const reader = await openReader(page);
  const pageOne = reader.locator('[data-pdf-page="1"]');
  await expect(reader.locator(".textLayer").nth(1)).toContainText(
    "More evidence",
    { timeout: 15000 },
  );

  // The reader owns Ctrl+A even if focus is still on the app behind it.
  await page.keyboard.press("Control+a");
  const initialSelected = await page.evaluate(
    () => window.getSelection()?.toString() ?? "",
  );
  expect(initialSelected).toContain("Research evidence");
  expect(initialSelected).not.toContain("Loose");
  await page.evaluate(() => window.getSelection()?.removeAllRanges());

  await pageOne.click({ button: "right", position: { x: 120, y: 160 } });
  const menu = page.getByRole("group", { name: "PDF actions" });
  await expect(menu).toBeVisible();
  await expect(
    menu.getByRole("button", { name: "Copy", exact: true }),
  ).toBeDisabled();
  await expect(
    menu.getByRole("button", { name: "Paste", exact: true }),
  ).toBeDisabled();
  await menu.getByRole("button", { name: "Select All", exact: true }).click();
  await expect(menu).toHaveCount(0);

  const selected = await page.evaluate(
    () => window.getSelection()?.toString() ?? "",
  );
  expect(selected).toContain("Research evidence");
  expect(selected).toContain("More evidence");
  expect(selected).not.toContain("PDF reader");
  // The app chrome is present on screen but deliberately outside the selection.
  expect(await page.locator("body").innerText()).toContain("Loose");
  expect(selected).not.toContain("Loose");

  // Ctrl+A while the pages own focus keeps the same PDF-only scope.
  await page.keyboard.press("Control+a");
  const keyboardSelected = await page.evaluate(
    () => window.getSelection()?.toString() ?? "",
  );
  expect(keyboardSelected).toContain("Research evidence");
  expect(keyboardSelected).not.toContain("Loose");

  const firstSpan = reader
    .locator(".textLayer")
    .first()
    .locator("span")
    .first();
  await firstSpan.click({ button: "right" });
  const copyMenu = page.getByRole("group", { name: "PDF actions" });
  const copy = copyMenu.getByRole("button", { name: "Copy", exact: true });
  await expect(copy).toBeEnabled();
  await copy.click();
  await expect
    .poll(() => page.evaluate(() => navigator.clipboard.readText()))
    .toContain("Research evidence");
  expect(await page.evaluate(() => navigator.clipboard.readText())).not.toContain(
    "Loose",
  );

  // Paste is scoped to the annotation field the menu was opened on.
  await reader
    .getByRole("button", { name: "Annotation tools", exact: true })
    .click();
  await reader
    .getByRole("button", { name: "Add point comment", exact: true })
    .click();
  await pageOne.click({ position: { x: 100, y: 150 } });
  const comment = reader.getByLabel("Comment on page 1");
  await comment.fill("Original");
  await page.evaluate(() => navigator.clipboard.writeText("Inserted-"));
  await comment.evaluate((el) => {
    const field = el as HTMLTextAreaElement;
    field.focus();
    field.setSelectionRange(0, 0);
    const rect = field.getBoundingClientRect();
    field.dispatchEvent(
      new MouseEvent("contextmenu", {
        bubbles: true,
        clientX: rect.left + 8,
        clientY: rect.top + 8,
      }),
    );
  });
  const fieldMenu = page.getByRole("group", { name: "PDF actions" });
  const paste = fieldMenu.getByRole("button", {
    name: "Paste",
    exact: true,
  });
  await expect(paste).toBeEnabled();
  await paste.click();
  await expect(comment).toHaveValue("Inserted-Original");
});

test("PDF context menu edits and deletes annotations without losing the draft", async ({
  page,
}) => {
  await boot(page);
  const reader = await openReader(page);
  await pointComment(page, "Context target");
  const article = reader.locator("[data-annotation-id]").first();
  const heading = article.locator(".pdf-annotation-heading");

  await heading.click({ button: "right" });
  const menu = page.getByRole("group", { name: "PDF actions" });
  await expect(
    menu.getByRole("button", { name: "Edit comment", exact: true }),
  ).toBeVisible();
  await expect(
    menu.getByRole("button", { name: "Insert quote into note", exact: true }),
  ).toBeEnabled();
  await menu
    .getByRole("button", { name: "Edit comment", exact: true })
    .click();
  await expect(reader.getByLabel("Comment on page 1")).toBeFocused();
  await expect(article).toHaveAttribute("data-selected", "true");

  await heading.click({ button: "right" });
  await page
    .getByRole("group", { name: "PDF actions" })
    .getByRole("button", { name: "Delete annotation", exact: true })
    .click();
  await expect(reader.locator(".pdf-comment-dot")).toHaveCount(0);
  await expect(reader.getByText("No annotations yet.")).toBeVisible();
  await expect(reader.getByRole("status")).toHaveText("Unsaved");
  await expect
    .poll(async () => (await draft(page))?.entries.length)
    .toBe(0);
});

test("PDF save control reports saved, saving, unsaved and failed states", async ({
  page,
}) => {
  await boot(page);
  const reader = await openReader(page);
  const save = reader.getByRole("button", {
    name: "Save annotations",
    exact: true,
  });
  const status = reader.getByRole("status");

  await expect(status).toHaveText("Saved");
  await expect(save).toHaveAttribute("data-state", "saved");
  await expect(save).toBeDisabled();

  await pointComment(page, "State check");
  await expect(status).toHaveText("Unsaved");
  await expect(save).toHaveAttribute("data-state", "unsaved");
  await expect(save).toBeEnabled();

  await page.evaluate(() => {
    (window as any).fixtureDelayAnnotationSave = true;
  });
  await save.click();
  await expect(status).toHaveText("Saving…");
  await expect(save).toHaveAttribute("data-state", "saving");
  await expect(save).toHaveAttribute("aria-busy", "true");
  await expect(save.locator(".pdf-save-spinner")).toBeVisible();

  // A change made while the request is in flight must never be reported saved.
  await reader.getByLabel("Comment on page 1").fill("Edited while saving");
  await page.evaluate(() => {
    (window as any).fixtureDelayAnnotationSave = false;
    (window as any).fixtureFinishAnnotationSave();
  });
  await expect(status).toHaveText("Unsaved");
  await expect(save).toHaveAttribute("data-state", "unsaved");

  await save.click();
  await expect(status).toHaveText("Saved");
  await expect(save).toHaveAttribute("data-state", "saved");

  await page.evaluate(() => {
    (window as any).fixtureAnnotationConflict = true;
  });
  await reader.getByLabel("Comment on page 1").fill("Conflict edit");
  await save.click();
  await expect(status).toHaveText("Save failed");
  await expect(save).toHaveAttribute("data-state", "failed");
  await expect(reader.getByRole("alert")).toContainText("CONFLICT");

  await page.evaluate(() => {
    (window as any).fixtureAnnotationConflict = false;
  });
  await save.click();
  await expect(status).toHaveText("Saved");
  await expect(reader.getByRole("alert")).toHaveCount(0);
});

test("PDF open survives a delayed reader module", async ({ page }) => {
  let releaseModule!: () => void;
  const moduleGate = new Promise<void>(resolve => { releaseModule = resolve; });
  let requested = false;
  await page.route('**/src/components/editor/PdfReader.tsx*', async route => {
    requested = true;
    await moduleGate;
    await route.continue();
  });
  try {
    await boot(page);
    // The editor is usable while the PDF module is still in flight. Opening
    // must retain the request rather than dispatch to a missing listener.
    await page.evaluate(() => window.dispatchEvent(new CustomEvent('prism-open-pdf', {
      detail: { documentId: 'a'.repeat(64) },
    })));
    await expect.poll(() => requested).toBe(true);
    releaseModule();
    const reader = page.getByRole('region', { name: 'PDF reader' });
    await expect(reader.locator('.textLayer').first()).toContainText('Research evidence', { timeout: 15000 });
  } finally {
    releaseModule();
    await page.unrouteAll({ behavior: 'wait' });
  }
});

test("PDF cancel preserves recovery; mouse-confirmed discard removes it on reopening", async ({
  page,
}) => {
  await boot(page);
  const reader = await openReader(page);
  await pointComment(page, "Recover me");
  await reader.getByRole("button", { name: "Close PDF" }).click();
  await expect(page.locator(".pdf-reader")).toHaveAttribute("inert", "");
  await page
    .getByRole("dialog")
    .getByRole("button", { name: "Cancel", exact: true })
    .click();
  await expect(reader.getByLabel("Comment on page 1")).toHaveValue(
    "Recover me",
  );
  expect((await draft(page)).entries[0].comment).toBe("Recover me");
  await boot(page);
  await openReader(page);
  await expect(reader.getByLabel("Comment on page 1")).toHaveValue(
    "Recover me",
  );
  await reader.getByRole("button", { name: "Close PDF" }).click();
  await page
    .getByRole("dialog")
    .getByRole("button", { name: "OK", exact: true })
    .click();
  await expect(reader).toHaveCount(0);
  expect(await draft(page)).toBeNull();
  await openReader(page);
  await expect(reader.getByText("No annotations yet.")).toBeVisible();
});

test("PDF edits during save retain newer text and advance recovery revision", async ({
  page,
}) => {
  await boot(page);
  const reader = await openReader(page);
  await pointComment(page, "First revision");
  await page.evaluate(() => {
    (window as any).fixtureDelayAnnotationSave = true;
  });
  await reader
    .getByRole("button", { name: "Save annotations", exact: true })
    .click();
  await expect
    .poll(() =>
      page.evaluate(() => typeof (window as any).fixtureFinishAnnotationSave),
    )
    .toBe("function");
  await reader.getByLabel("Comment on page 1").fill("Newer revision");
  await page.evaluate(() => {
    (window as any).fixtureFinishAnnotationSave();
  });
  await expect(
    reader.getByRole("button", { name: "Save annotations", exact: true }),
  ).toBeEnabled();
  await expect(reader.getByRole("status")).toHaveText("Unsaved");
  await expect.poll(async () => (await draft(page))?.revision).toBe(1);
  expect((await draft(page)).entries[0].comment).toBe("Newer revision");
  await boot(page);
  await openReader(page);
  await expect(reader.getByLabel("Comment on page 1")).toHaveValue(
    "Newer revision",
  );
  await reader
    .getByRole("button", { name: "Save annotations", exact: true })
    .click();
  await expect(reader.getByRole("status")).toHaveText("Saved");
  expect(await draft(page)).toBeNull();
});

test("task edits autosave and undo; self embeds refresh; local media resolves fragments", async ({
  page,
}) => {
  await boot(
    page,
    "# Original\n\n- [ ] Verify\n\n![[Loose]]\n\n![Local](../attachments/research.png#preview)\n",
  );
  const editor = page.locator('[data-region="editor"]');
  const cm = editor.locator(".cm-content");
  await expect(cm).toContainText("- [ ] Verify");
  // Edit the GFM task marker directly in source mode; autosave persists it.
  await cm.press("Control+Home");
  await cm.press("ArrowDown");
  await cm.press("ArrowDown");
  await cm.press("Home");
  await cm.press("ArrowRight");
  await cm.press("ArrowRight");
  await cm.press("ArrowRight");
  await cm.press("Delete");
  await page.keyboard.type("x");
  await expect(cm).toContainText("- [x] Verify");
  await expect
    .poll(() =>
      page.evaluate(
        () => (window as any).fixtureNoteContents["/vault/Loose.md"],
      ),
    )
    .toContain("- [x] Verify");
  for (let i = 0; i < 4; i++) {
    if ((await cm.innerText()).includes("- [ ] Verify")) break;
    await cm.press("Control+z");
  }
  await expect(cm).toContainText("- [ ] Verify");
  await expect
    .poll(() =>
      page.evaluate(
        () => (window as any).fixtureNoteContents["/vault/Loose.md"],
      ),
    )
    .toContain("- [ ] Verify");
  await cm.press("Control+Home");
  await cm.press("End");
  await page.keyboard.type(" revised");
  await expect(cm).toContainText("# Original revised");
  // Self embeds render in Read mode and refresh from the edited content.
  await editor.getByRole("button", { name: "Read", exact: true }).click();
  await expect(editor.locator(".embedded-note")).toContainText(
    "Original revised",
  );
  await expect(editor.locator(".embedded-note")).toHaveCount(1);
  await expect
    .poll(() =>
      editor
        .locator('img[alt="Local"]')
        .first()
        .evaluate(
          (img: HTMLImageElement) => img.complete && img.naturalWidth > 0,
        ),
    )
    .toBe(true);
  expect(
    await page.evaluate(() =>
      (window as any).fixtureCalls
        .filter((c: any) => c.command === "research_asset")
        .every((c: any) => c.args.target === "../attachments/research.png"),
    ),
  ).toBe(true);
});

test("note preview keyboard entry and Escape restore trigger focus", async ({
  page,
}) => {
  await boot(page, "# Research\n\n[[Loose]]\n");
  await page.getByRole("button", { name: "Read", exact: true }).click();
  const trigger = page
    .locator('[data-region="editor"] .note-link-trigger')
    .first();
  await trigger.focus();
  await trigger.press("ArrowDown");
  const popup = page.getByRole("group", { name: "Preview of Loose" });
  await expect(popup.getByRole("button", { name: "Open note" })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(popup).toHaveCount(0);
  await expect(trigger).toBeFocused();
});

for (const theme of ["industrial", "gloss"])
  for (const mode of ["light", "dark"]) {
    test(`editor and PDF controls in ${theme} ${mode} at narrow width`, async ({
      page,
    }) => {
      await page.goto(
        `/tests/notebook/app-harness.html?theme=${theme}&mode=${mode}&view=editor&research`,
      );
      await expect(page.locator(".sidebar")).toBeVisible({ timeout: 45000 });
      await waitForAppRevealed(page);
      await page.locator('[data-note-path="/vault/Loose.md"]').click();
      await page
        .getByRole("button", { name: "AI assistant", exact: true })
        .click();
      await page.setViewportSize({ width: 720, height: 900 });
      const editor = page.locator('[data-region="editor"]');
      const radius = theme === "industrial" ? 0 : 12;
      // Selected ink must always accompany its intended accent fill.
      for (const selector of ['.editor-mode-group button[aria-pressed="true"]', '.linkhub-tabs button[aria-selected="true"]']) {
        const selected = editor.locator(selector);
        if (await selected.count()) {
          expect(await selected.evaluate(el => {
            const probe = document.createElement('span');
            probe.style.backgroundColor = 'var(--nb-selected-bg)';
            probe.style.color = 'var(--nb-selected-ink)';
            el.append(probe);
            const expected = getComputedStyle(probe);
            const actual = getComputedStyle(el);
            const matches = actual.backgroundColor === expected.backgroundColor && actual.color === expected.color;
            probe.remove();
            return matches;
          })).toBe(true);
        }
      }

      await editor.locator('.cm-content').fill('Evidence evidence EVIDENCE');
      const toolsTrigger = editor.getByRole('button', { name: 'Tools', exact: true });
      await toolsTrigger.click();
      const toolsSurface = page.getByRole('menu', { name: 'Tools' });
      await expect(toolsSurface).toBeVisible();
      const menuBounds = await toolsSurface.boundingBox();
      const editorBounds = await editor.boundingBox();
      expect(menuBounds!.x).toBeGreaterThanOrEqual(editorBounds!.x);
      expect(menuBounds!.x + menuBounds!.width).toBeLessThanOrEqual(720);
      expect(menuBounds!.y + menuBounds!.height).toBeLessThanOrEqual(900);
      const toolsRadius = await toolsSurface.evaluate(el => parseFloat(getComputedStyle(el).borderTopLeftRadius));
      expect(toolsRadius).toBeGreaterThanOrEqual(9);
      expect(toolsRadius).toBeLessThanOrEqual(12);
      if (theme === 'industrial') {
        expect(await toolsSurface.evaluate(el => getComputedStyle(el).backgroundColor)).toMatch(/^rgb\(/);
      } else {
        expect(await toolsSurface.evaluate(el =>
          [el, ...el.querySelectorAll('*')].some(node => {
            const bg = getComputedStyle(node).backgroundColor;
            return bg !== 'rgba(0, 0, 0, 0)' && bg !== 'transparent';
          })
        )).toBe(true);
      }
      await expect(toolsSurface.getByText(/Move to folder/i)).toHaveCount(0);
      await page.screenshot({ path: `/tmp/prism-tools-${theme}-${mode}.png` });
      await toolsSurface.getByRole('button', { name: 'Find & export', exact: true }).click();
      await page.getByRole('menu', { name: 'Find & export' }).getByRole('button', { name: 'Find in note', exact: true }).click();
      const find = editor.getByRole('search', { name: 'Find in note' });
      const query = find.getByRole('textbox', { name: 'Find in note' });
      await query.fill('evidence');
      await expect(find.locator('.editor-find-count')).toHaveText('1/3');
      await query.press('Enter');
      await expect(find.locator('.editor-find-count')).toHaveText('2/3');
      await query.press('Shift+Enter');
      await expect(find.locator('.editor-find-count')).toHaveText('1/3');
      await find.getByRole('button', { name: 'Match case', exact: true }).click();
      await expect(find.locator('.editor-find-count')).toHaveText('1/1');
      const caseButton = find.getByRole('button', { name: 'Match case', exact: true });
      await expect.poll(() => caseButton.evaluate(el => {
        const probe = document.createElement('span');
        probe.style.backgroundColor = 'var(--nb-selected-bg)';
        el.append(probe);
        const expected = getComputedStyle(probe).backgroundColor;
        probe.remove();
        return getComputedStyle(el).backgroundColor === expected;
      })).toBe(true);
      expect(await find.evaluate(el => getComputedStyle(el).backgroundColor)).toMatch(/^rgb\(/);
      expect(await find.evaluate(el => parseFloat(getComputedStyle(el).borderTopLeftRadius))).toBe(radius);
      const bounds = await find.boundingBox();
      expect(bounds!.x).toBeGreaterThanOrEqual(0);
      expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(720);
      await page.screenshot({ path: `/tmp/prism-find-${theme}-${mode}.png` });
      await query.press('Escape');
      await expect(find).toHaveCount(0);
      const sourceMode = editor.getByRole('radio', { name: 'Source', exact: true })
        .or(editor.getByRole('button', { name: 'Source', exact: true }));
      await sourceMode.click();
      const reader = await openReader(page);
      expect(await reader.evaluate(el => getComputedStyle(el).backgroundColor)).toMatch(/^rgb\(/);
      // At narrow widths the header wraps, but the visible top row must stay
      // aligned with Close while annotations remains underneath it.
      const pdfClose = reader.getByRole("button", { name: "Close PDF" });
      const pdfFind = reader.locator('.pdf-find-toggle');
      const pdfRotate = reader.getByRole("button", { name: "Rotate", exact: true });
      const pdfPen = reader.getByRole("button", { name: "Annotation tools", exact: true });
      const pdfSave = reader.getByRole("button", { name: "Save annotations", exact: true });
      const pdfAnnotation = reader.getByRole("button", { name: /Annotations \(\d+\)/ });
      const closeBox = await pdfClose.boundingBox();
      const findBox = await pdfFind.boundingBox();
      const rotateBox = await pdfRotate.boundingBox();
      const annotationBox = await pdfAnnotation.boundingBox();
      for (const box of [findBox, rotateBox]) {
        expect(Math.abs(box!.y - closeBox!.y)).toBeLessThan(2);
      }
      expect(Math.abs(annotationBox!.x - closeBox!.x)).toBeLessThan(2);
      expect(annotationBox!.y).toBeGreaterThan(closeBox!.y + closeBox!.height - 1);
      const contrast = (locator: ReturnType<typeof reader.getByRole>) => locator.evaluate(el => {
        const parse = (color: string) => {
          const [r, g, b, a = 1] = color.match(/[\d.]+/g)?.map(Number) ?? [0, 0, 0, 1];
          return { r, g, b, a };
        };
        const luminance = ({ r, g, b }: { r: number; g: number; b: number }) => {
          const components = [r, g, b].map(n => {
            const value = n / 255;
            return value <= .04045 ? value / 12.92 : ((value + .055) / 1.055) ** 2.4;
          });
          return components[0] * .2126 + components[1] * .7152 + components[2] * .0722;
        };
        // Menu rows are intentionally transparent over the menu surface, so
        // composite the ancestor backgrounds into the true painted backdrop.
        type Rgba = { r: number; g: number; b: number; a: number };
        let fill: Rgba = { r: 0, g: 0, b: 0, a: 0 };
        const layer = (top: Rgba, below: Rgba): Rgba => {
          const a = top.a + below.a * (1 - top.a);
          if (a === 0) return { r: 0, g: 0, b: 0, a: 0 };
          return {
            r: (top.r * top.a + below.r * below.a * (1 - top.a)) / a,
            g: (top.g * top.a + below.g * below.a * (1 - top.a)) / a,
            b: (top.b * top.a + below.b * below.a * (1 - top.a)) / a,
            a,
          };
        };
        const page = parse(getComputedStyle(document.documentElement).backgroundColor);
        fill = page.a >= .999 ? page : { r: 255, g: 255, b: 255, a: 1 };
        const chain: Rgba[] = [];
        for (let node: Element | null = el; node; node = node.parentElement) {
          const bg = parse(getComputedStyle(node).backgroundColor);
          if (bg.a > 0) chain.unshift(bg);
        }
        for (const bg of chain) fill = layer(bg, fill);
        const ink = luminance(parse(getComputedStyle(el).color));
        const backdrop = luminance(fill);
        return (Math.max(ink, backdrop) + .05) / (Math.min(ink, backdrop) + .05);
      });
      const tools = reader.getByRole('button', { name: 'Annotation tools', exact: true });
      await tools.click();
      expect(await contrast(reader.getByRole('button', { name: 'Add point comment', exact: true }))).toBeGreaterThanOrEqual(4.5);
      await reader.getByRole('button', { name: 'Add point comment', exact: true }).click();
      await tools.click();
      expect(await contrast(reader.getByRole('button', { name: 'Add point comment', exact: true }))).toBeGreaterThanOrEqual(4.5);
      await tools.click();

      expect(await reader.locator('.pdf-page').first().evaluate(el => parseFloat(getComputedStyle(el).borderTopLeftRadius))).toBe(0);
      await reader.getByRole('button', { name: 'Find in PDF', exact: true }).click();
      const searchField = reader.locator('.pdf-find-field');
      const searchAction = reader.getByRole('button', { name: 'Search PDF', exact: true });
      const modal = reader.locator('.pdf-find-modal');
      const shell = reader.locator('.pdf-pages-shell');
      await expect(modal).toBeVisible();
      await expect(reader.locator('.pdf-find-inline')).toHaveCount(0);
      await expect(reader.locator('.pdf-toolbar .pdf-find-field')).toHaveCount(0);
      await expect(reader.getByRole('textbox', { name: 'Find in PDF' })).toBeFocused();
      await expect(pdfFind).toHaveAccessibleName('Close search');
      await expect(pdfFind).toHaveAttribute('aria-controls', 'pdf-find');
      for (const control of [pdfFind, pdfPen, pdfSave, pdfClose]) {
        await expect(control).toBeVisible();
        expect(Math.abs((await control.boundingBox())!.y - closeBox!.y)).toBeLessThan(2);
      }
      // The floating find panel belongs to the page viewport, not the toolbar
      // or the annotations column, and is pinned 8px from its top-right.
      const shellBox = await shell.boundingBox();
      const modalBox = await modal.boundingBox();
      expect(modalBox!.x).toBeGreaterThanOrEqual(shellBox!.x);
      expect(shellBox!.x + shellBox!.width - (modalBox!.x + modalBox!.width)).toBeGreaterThanOrEqual(4);
      expect(shellBox!.x + shellBox!.width - (modalBox!.x + modalBox!.width)).toBeLessThanOrEqual(10);
      expect(modalBox!.y - shellBox!.y).toBeGreaterThanOrEqual(4);
      expect(modalBox!.y - shellBox!.y).toBeLessThanOrEqual(10);
      expect(modalBox!.width).toBeLessThanOrEqual(340);
      expect(modalBox!.width).toBeLessThanOrEqual(shellBox!.width - 16);
      const fieldBox = await searchField.boundingBox();
      const searchActionBox = await searchAction.boundingBox();
      expect(fieldBox!.x).toBeGreaterThanOrEqual(modalBox!.x + 6);
      expect(fieldBox!.x + fieldBox!.width).toBeLessThanOrEqual(modalBox!.x + modalBox!.width - 6);
      expect(fieldBox!.width).toBeGreaterThan(modalBox!.width - 24);
      expect(searchActionBox!.x).toBeGreaterThanOrEqual(fieldBox!.x);
      expect(
        searchActionBox!.x + searchActionBox!.width,
      ).toBeLessThanOrEqual(fieldBox!.x + fieldBox!.width);
      expect(
        Math.abs(
          searchActionBox!.y +
            searchActionBox!.height / 2 -
            (fieldBox!.y + fieldBox!.height / 2),
        ),
      ).toBeLessThan(2);
      await expect(searchAction.locator('svg')).toHaveAttribute('data-icon-name', 'CornerDownLeft');
      await reader.getByRole('textbox', { name: 'Find in PDF' }).fill('Research');
      await searchAction.click();
      const status = reader.locator('.pdf-find-status');
      await expect(status).toHaveText('1 matching page');
      const pageChip = reader.getByRole('button', { name: 'Page 1', exact: true });
      await expect(pageChip).toBeVisible();
      const resultFieldBox = await searchField.boundingBox();
      const resultActionBox = await searchAction.boundingBox();
      const resultStatusBox = await status.boundingBox();
      const pageChipBox = await pageChip.boundingBox();
      expect(resultFieldBox!.width).toBeGreaterThan(modalBox!.width - 24);
      expect(resultActionBox!.x).toBeGreaterThanOrEqual(resultFieldBox!.x);
      expect(
        resultActionBox!.x + resultActionBox!.width,
      ).toBeLessThanOrEqual(resultFieldBox!.x + resultFieldBox!.width);
      // Results stack under the field inside the panel and stay in bounds.
      for (const box of [resultStatusBox, pageChipBox]) {
        expect(box!.x).toBeGreaterThanOrEqual(modalBox!.x + 6);
        expect(box!.x + box!.width).toBeLessThanOrEqual(modalBox!.x + modalBox!.width - 6);
        expect(box!.y).toBeGreaterThanOrEqual(resultFieldBox!.y + resultFieldBox!.height - 1);
      }
      expect(pageChipBox!.x).toBeGreaterThan(
        resultStatusBox!.x + resultStatusBox!.width,
      );
      const resultsBox = await reader.locator('.pdf-find-results').boundingBox();
      expect(resultsBox!.y).toBeGreaterThan(fieldBox!.y + fieldBox!.height - 1);
      const modalWithResultsBox = await modal.boundingBox();
      expect(
        modalWithResultsBox!.y + modalWithResultsBox!.height,
      ).toBeLessThanOrEqual(shellBox!.y + shellBox!.height + 0.5);
      expect(
        await page.evaluate(
          () => document.documentElement.scrollWidth <= innerWidth,
        ),
      ).toBe(true);
      await page.screenshot({ path: `/tmp/prism-pdf-${theme}-${mode}.png` });

      // Esc and the accent-filled toolbar toggle both close the floating panel.
      await page.keyboard.press('Escape');
      await expect(modal).toHaveCount(0);
      await expect(pdfFind).toBeFocused();
      await expect(pdfFind).toHaveAccessibleName('Find in PDF');
      await pdfFind.click();
      await expect(modal).toBeVisible();
      await expect(pdfFind).toHaveAccessibleName('Close search');
      await pdfFind.click();
      await expect(modal).toHaveCount(0);
      await expect(pdfFind).toBeFocused();

      await reader
        .getByRole("button", { name: "Zoom in", exact: true })
        .click();
      await reader.getByRole("button", { name: "Rotate", exact: true }).click();
      await reader
        .getByRole("button", { name: "Next page", exact: true })
        .click();
      await expect(
        reader.getByRole("spinbutton", { name: "Page", exact: true }),
      ).toHaveValue("2");
      expect(
        await page.evaluate(
          () => document.documentElement.scrollWidth <= innerWidth,
        ),
      ).toBe(true);
      await reader.getByRole("button", { name: "Close PDF" }).click();
    });
  }

test("invalid PDF recovery remains downloadable and can be explicitly cleared", async ({
  page,
}) => {
  await boot(page);
  await page.evaluate(() =>
    localStorage.setItem(
      `prism_pdf_draft:${encodeURIComponent("/vault")}:${"a".repeat(64)}`,
      JSON.stringify({
        version: 1,
        documentId: "a".repeat(64),
        revision: 0,
        entries: [{ id: "broken", page: 1 }],
      }),
    ),
  );
  const reader = await openReader(page);
  await expect(reader.getByRole("alert")).toContainText(
    "recovery draft is invalid",
  );
  await expect(reader.getByText("No annotations yet.")).toBeVisible();
  await expect(
    reader.getByRole("button", { name: "Download unsaved draft" }),
  ).toBeVisible();
  expect(await draft(page)).not.toBeNull();
  await reader
    .getByRole("button", { name: "Reload saved annotations" })
    .click();
  await page
    .getByRole("dialog")
    .getByRole("button", { name: "OK", exact: true })
    .click();
  await expect(reader.getByRole("status")).toHaveText("Saved");
  // The confirm closes after the exit animation; poll so the reload's
  // draft cleanup lands before asserting.
  await expect.poll(() => draft(page)).toBeNull();
});

test("PDF relinking does not leak into a later reload", async ({ page }) => {
  await boot(page);
  const reader = await openReader(page);
  await pointComment(page, "Draft");
  await page.evaluate(() => {
    (window as any).fixtureAnnotationConflict = true;
  });
  await reader
    .getByRole("button", { name: "Save annotations", exact: true })
    .click();
  await expect(reader.getByRole("alert")).toContainText("CONFLICT");
  await reader.getByRole("button", { name: "Relink identical PDF" }).click();
  await expect(reader.getByRole("alert")).toContainText("Recovered unsaved");
  await reader
    .getByRole("button", { name: "Reload saved annotations" })
    .click();
  await page
    .getByRole("dialog")
    .getByRole("button", { name: "OK", exact: true })
    .click();
  await expect(reader.getByRole("status")).toHaveText("Saved");
  // The reload re-open is an async effect: the status flips synchronously on
  // setDirty(false) while research.open lands a tick later. Poll instead of
  // asserting immediately so parallel-worker load can't win the race.
  await expect
    .poll(() =>
      page.evaluate(() =>
        (window as any).fixtureCalls
          .filter((c: any) => c.command === "research_open_pdf")
          .map((c: any) => c.args.relink),
      ),
    )
    .toEqual([false, true, false]);
});

test("PDF icons, palette, scrolling and collapsed drafts remain usable", async ({ page }) => {
  await boot(page);
  const reader = await openReader(page);
  for (const name of ["Zoom in", "Zoom out", "Rotate", "Previous page", "Next page", "Find in PDF", "Annotation tools", "Save annotations", "Close PDF"]) {
    const button = reader.getByRole("button", { name, exact: true });
    await expect(button.locator("svg")).toBeVisible();
    await expect(button).toHaveAttribute("title", /\S/);
  }
  const annotationToggle = reader.getByRole("button", { name: /Annotations \(0\)/ });
  await expect(annotationToggle.locator("svg")).toBeVisible();
  await expect(annotationToggle).toHaveAttribute("title", /\S/);
  await reader.getByRole("button", { name: "Annotation tools", exact: true }).click();
  await reader.getByRole("button", { name: "pink", exact: true }).click();
  await expect(reader.getByRole("button", { name: "pink", exact: true })).toHaveAttribute("aria-pressed", "true");
  await reader.getByRole("button", { name: "Annotation tools", exact: true }).click();
  await pointComment(page, "Unsaved comment that must survive collapsing");
  const toggle = () => reader.getByRole("button", { name: /Annotations \(1\)/ }).click();
  await toggle();
  await expect(reader.getByRole("complementary", { name: "Annotations" })).toBeHidden();
  await toggle();
  await expect(reader.getByLabel("Comment on page 1")).toHaveValue("Unsaved comment that must survive collapsing");
  await reader.getByRole("button", { name: "Annotation color on page 1: pink" }).click();
  await reader.getByRole("button", { name: "blue", exact: true }).click();
  await expect(reader.getByRole("button", { name: "Annotation color on page 1: blue" })).toBeVisible();
  await reader.locator('.pdf-pages').evaluate(el => { el.scrollTop = el.scrollHeight; });
  await expect(reader.getByRole("spinbutton", { name: "Page", exact: true })).toHaveValue("2");
  await reader.locator('.pdf-pages').evaluate(el => { el.scrollTop = 0; });
  await expect(reader.getByRole("spinbutton", { name: "Page", exact: true })).toHaveValue("1");
  await reader.getByRole("button", { name: "Close PDF", exact: true }).click();
  await expect(page.getByRole("dialog")).toContainText("Discard unsaved PDF annotations?");
});

test("long annotation headings wrap without truncation or horizontal overflow", async ({ page }) => {
  await boot(page);
  const text = "A long research excerpt " + "unbroken".repeat(45);
  await page.evaluate(text => {
    localStorage.setItem(`prism_pdf_draft:${encodeURIComponent('/vault')}:${'a'.repeat(64)}`, JSON.stringify({
      version: 1, documentId: 'a'.repeat(64), revision: 0,
      entries: [{ id: 'long', page: 1, rects: [[10, 10, 30, 30]], text, comment: 'Comment', color: 'yellow', createdAt: Date.now(), updatedAt: Date.now() }],
    }));
  }, text);
  const reader = await openReader(page);
  const heading = reader.locator('.pdf-annotation-heading');
  await expect(heading).toContainText(text);
  expect(await heading.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  expect(await reader.locator('.pdf-annotations').evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
});

for (const theme of ['industrial', 'gloss']) {
  for (const mode of ['light', 'dark']) {
    test(`PDF annotation colors and shapes in ${theme} ${mode}`, async ({ page }) => {
      await page.goto(`/tests/notebook/app-harness.html?theme=${theme}&mode=${mode}&view=editor&research`);
      await expect(page.locator('.sidebar')).toBeVisible({ timeout: 45000 });
      await waitForAppRevealed(page);
      await page.evaluate((text) => {
        (window as any).fixtureNoteContents["/vault/Loose.md"] = text;
      }, "# Research\n\nA **bold** idea.\n");
      const note = page.locator('[data-note-path="/vault/Loose.md"]');
      await expect(note).toBeVisible({ timeout: 45000 });
      await note.click();
      await expect(
        page.locator('[data-region="editor"] .cm-content'),
      ).toContainText("Research", { timeout: 45000 });
      await page.evaluate(() => {
        localStorage.setItem(`prism_pdf_draft:${encodeURIComponent('/vault')}:${'a'.repeat(64)}`, JSON.stringify({
          version: 1, documentId: 'a'.repeat(64), revision: 0,
          entries: [{ id: 'color-test', page: 1, rects: [[70, 710, 230, 728]], text: 'A long selected excerpt with multiple lines of research evidence. '.repeat(5), comment: 'Evidence', color: 'yellow', createdAt: Date.now(), updatedAt: Date.now() }],
        }));
      });
      const reader = await openReader(page);
      const heading = reader.locator('.pdf-annotation-heading');
      await expect(heading).toBeVisible({ timeout: 15000 });
      await heading.click();
      const mark = reader.locator('.pdf-mark').first();
      await expect(mark).toHaveAttribute('data-selected', 'true');
      await expect(mark).toHaveCSS('outline-style', 'none');
      await expect(mark).toHaveCSS('background-color', 'rgb(245, 212, 66)');
      await expect(heading).toHaveCSS('border-top-width', '0px');
      for (const control of [heading, reader.getByLabel('Comment on page 1')]) {
        expect(await control.evaluate(el => parseFloat(getComputedStyle(el).borderTopLeftRadius))).toBeLessThanOrEqual(12);
        expect(await control.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
      }
      const picker = reader.getByRole('button', { name: 'Annotation color on page 1: yellow', exact: true });
      const swatch = picker.locator('.pdf-color-swatch');
      expect((await swatch.boundingBox())!.width).toBeGreaterThanOrEqual(18);
      expect((await swatch.boundingBox())!.height).toBeGreaterThanOrEqual(18);
      await expect(swatch).toHaveCSS('background-color', 'rgb(245, 212, 66)');
      await picker.click();
      const blue = reader.getByRole('button', { name: 'blue', exact: true });
      expect((await blue.locator('.pdf-color-swatch').boundingBox())!.width).toBeGreaterThanOrEqual(18);
      await blue.click();
      await expect(mark).toHaveCSS('background-color', 'rgb(101, 168, 245)');
      await expect(reader.getByRole('button', { name: 'Annotation color on page 1: blue', exact: true }).locator('.pdf-color-swatch')).toHaveCSS('background-color', 'rgb(101, 168, 245)');
      // Keyboard focus must remain visible even though marks have none.
      // Industrial uses outline; gloss uses a box-shadow ring.
      await heading.focus();
      await page.keyboard.press('Tab');
      await expect(reader.getByLabel('Comment on page 1')).toBeFocused();
      await expect.poll(async () => await reader.getByLabel('Comment on page 1').evaluate(el => {
        const style = getComputedStyle(el);
        return style.outlineStyle !== 'none' || style.boxShadow !== 'none';
      })).toBe(true);
      if (theme === 'gloss' && mode === 'dark') await page.screenshot({ path: '/tmp/prism-pdf-annotation-fix.png' });
    });
  }
}
