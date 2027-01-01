/**
 * Page excerpts as plain text. Sessions saved earlier keep the Markdown of the
 * page; only what is clearly Markdown is removed, so "C#", "-5 °C" or a pipe in
 * a sentence stay as written.
 */
const TABLE_RULE = /\|(?:[ \t]*:?-{3,}:?[ \t]*\|)+(?:[ \t]*:?-{3,}:?)?|(?:[ \t]*:?-{3,}:?[ \t]*\|)+/g;
const LINK = /!?\[((?:[^[\]]|\[[^[\]]*\])*)\]\((?:https?:|mailto:|www\.|[/#.])(?:[^()\s]|\([^()\s]*\))*(?:[ \t]+"[^"]*")?\)/g;
// A link whose address was cut off with the end of the excerpt.
const CUT_LINK = /!?\[([^[\]]*)\]\((?:https?:\/\/)?[^()\s]*$/;

function plainLine(line: string): string {
  const table = /^\s*\|\s|\s\|\s*$/.test(line) || line.search(TABLE_RULE) >= 0;
  let text = table
    ? line.replace(TABLE_RULE, '|').split('|').map((cell) => cell.trim()).filter(Boolean).join(' · ')
    : line;
  if (/^\s*(?:(?:-[ \t]*){3,}|(?:\*[ \t]*){3,}|(?:_[ \t]*){3,})$/.test(text)) return '';
  text = text
    .replace(/^\s*[-*+•]\s+(?:\[[ xX]\]\s+)?/, '')
    .replace(/^\s*#{1,6}\s+/, '')
    // Excerpts run together on one line keep their later heading marks.
    .replace(/(\s)#{2,6}\s+(?=\S)/g, '$1');
  return text;
}

export function plainPassage(raw: string): string {
  return raw
    .replace(LINK, '$1')
    .replace(CUT_LINK, '$1')
    .replace(/(^|[^\w*])\*\*(?=\S)([^*\n]*[^*\s])\*\*(?![\w*])/g, '$1$2')
    .split('\n')
    .map(plainLine)
    .join(' ')
    .replace(/\s+/g, ' ')
    .trim();
}
