import { test, expect } from "@playwright/test";
import {
  extractInlineTags,
  mergeNoteTags,
  propertyChange,
  readProperties,
  removeInlineTag,
} from "../../src/components/editor/properties";
import { waitForAppRevealed } from './helpers/appRevealed';
const apply = (
  text: string,
  key: Parameters<typeof propertyChange>[1],
  value: string | string[],
) => {
  const c = propertyChange(text, key, value);
  return text.slice(0, c.from) + c.insert + text.slice(c.to);
};
test("properties preserve unrelated bytes, comments, Unicode and CRLF", () => {
  const source =
    '---\r\n# research metadata\r\ncustom: {keep: "yes"}\r\ntags: [old] # retain comment\r\naliases:\r\n  - "Research, notes"\r\n  - தமிழ்\r\nstatus: Draft\r\n---\r\n# Body\r\nUnchanged text.\r\n';
  let next = apply(source, "tags", ["science", "தமிழ்"]);
  expect(next).toContain('custom: {keep: "yes"}\r\n');
  expect(next).toContain("# retain comment");
  expect(next.endsWith("# Body\r\nUnchanged text.\r\n")).toBe(true);
  next = apply(next, "aliases", ["A, B", "C"]);
  expect(readProperties(next).error).toBe("");
  expect(readProperties(next).values.aliases).toEqual(["A, B", "C"]);
  expect(next).toContain("status: Draft");
});
test("properties reject malformed and unsupported YAML without altering it", () => {
  for (const source of [
    "---\ntags: [broken\n---\nBody",
    "---\ntags: a\ntags: b\n---\nBody",
    "---\nstatus: {nested: yes}\n---\nBody",
    "---\ntags: [a]\nBody",
  ])
    expect(() => apply(source, "status", "Complete")).toThrow();
});
test("properties create frontmatter only on edit and safely quote values", () => {
  const source = "# Body\n";
  expect(readProperties(source).values.tags).toEqual([]);
  const next = apply(source, "source", "https://example.com/a?b=c#d");
  expect(next.endsWith(source)).toBe(true);
  expect(readProperties(next).values.source).toBe(
    "https://example.com/a?b=c#d",
  );
  expect(
    readProperties(
      apply("---\ncustom: yes\n---\nBody", "tags", ["a:b", "#foo"]),
    ).values.tags,
  ).toEqual(["a:b", "#foo"]);
});

test("inline tags skip frontmatter, code fences, inline code, wikilinks and emails", () => {
  const content = [
    "---",
    "tags: [frontmatter-tag]",
    "---",
    "Body @Physics and @physics plus @chemistry-lab.",
    "Email user@example.com and [[Note|@Math]] are never tags.",
    "Inline `@code-tag` and ``@double-code`` are skipped.",
    "```md",
    "@fenced-tag",
    "```",
    "~~~",
    "@tilde-tag",
    "~~~",
    "Final @Done_2.",
  ].join("\n");
  expect(extractInlineTags(content)).toEqual([
    "Physics",
    "chemistry-lab",
    "Done_2",
  ]);
  expect(mergeNoteTags(["@Physics", "frontmatter-tag"], ["physics", "Math"])).toEqual([
    "Physics",
    "frontmatter-tag",
    "Math",
  ]);
});

test("removeInlineTag strips only the leading @ in the body", () => {
  const content = [
    "---",
    "tags: [physics]",
    "---",
    "Keep @Physics and @physics-lab; contact user@physics.org.",
    "Drop @physics here and `@physics` there.",
    "```",
    "@physics",
    "```",
  ].join("\n");
  const next = removeInlineTag(content, "physics");
  expect(next).toContain("tags: [physics]");
  expect(next).toContain("Keep Physics and @physics-lab; contact user@physics.org.");
  expect(next).toContain("Drop physics here and `@physics` there.");
  expect(next).toContain("```\n@physics\n```");
  expect(removeInlineTag(next, "physics")).toBe(next);
});

test("typing @tag syncs Properties and removing it strips @ and frontmatter", async ({ page }) => {
  test.setTimeout(90000);
  await page.goto("/tests/notebook/app-harness.html?view=editor");
  await expect(page.locator(".sidebar")).toBeVisible({ timeout: 45000 });
  await waitForAppRevealed(page);
  await page.locator('[data-note-path="/vault/Loose.md"]').click();
  const editor = page.locator("[data-region='editor'] .cm-content");
  await expect(editor).toBeVisible();
  await editor.click();
  await page.keyboard.press("Control+End");
  await page.keyboard.type("\n@physics");
  await expect(page.locator(".cm-content .topic-tag").filter({ hasText: "@physics" })).toBeVisible();

  // Typing @physics in the note immediately shows `physics` in Properties.
  await page.locator(".note-properties summary").click();
  const tags = page.getByLabel("Tags", { exact: true });
  await expect(tags).toHaveValue(/physics/);

  // Adding a second tag in Properties writes it to YAML frontmatter.
  await tags.fill("physics\nchemistry");
  await tags.blur();
  await expect(tags).toHaveValue(/chemistry/);
  await expect(editor).toContainText('tags: ["chemistry"]');

  // Removing an inline tag strips its @ from the body.
  await tags.fill("chemistry");
  await tags.blur();
  await expect(tags).toHaveValue("chemistry");
  await expect(editor).not.toContainText("@physics");
  await expect(editor).toContainText("physics");

  // Removing a frontmatter tag drops it from YAML.
  await tags.fill("");
  await tags.blur();
  await expect(tags).toHaveValue("");
  await expect(editor).toContainText("tags: []");

  // Emails are never treated as tags, in Properties or decorations.
  await editor.click();
  await page.keyboard.press("Control+End");
  await page.keyboard.type("\nuser@example.com");
  await expect(tags).toHaveValue("");
  await expect(page.locator(".cm-content .topic-tag")).toHaveCount(0);
});
