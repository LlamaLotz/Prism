/**
 * Removes model reasoning wrappers so neither the chat transcript nor the
 * tool-call parser sees chain-of-thought blocks. Both DeepSeek (`<think…>`) and
 * providers that emit `<thought>…</thought>` are handled, repeatedly and
 * case-insensitively.
 */
export function stripReasoningTags(text: string): string {
  let value = String(text ?? '');
  let previous = '';
  while (value !== previous) {
    previous = value;
    value = value
      .replace(/<think(?:ing)?>[\s\S]*?<\/think(?:ing)?>/gi, '')
      .replace(/<thought>[\s\S]*?<\/thought>/gi, '');
  }
  // Tolerate an unterminated trailing reasoning block (streaming cut-offs).
  value = value
    .replace(/<think(?:ing)?>[\s\S]*$/gi, '')
    .replace(/<thought>[\s\S]*$/gi, '');
  return value;
}

/** Coerces any model completion shape into plain assistant text. */
export function completionText(value: unknown): string {
  if (typeof value === 'string') return stripReasoningTags(value).trim();
  if (value && typeof value === 'object') {
    const record = value as { content?: unknown; text?: unknown; message?: unknown; choices?: unknown };
    if (typeof record.content === 'string') return stripReasoningTags(record.content).trim();
    if (typeof record.text === 'string') return stripReasoningTags(record.text).trim();
    if (Array.isArray(record.choices)) {
      const first = record.choices[0] as { message?: { content?: unknown }; text?: unknown } | undefined;
      if (first && typeof first.message?.content === 'string') return stripReasoningTags(first.message.content).trim();
      if (first && typeof first.text === 'string') return stripReasoningTags(first.text).trim();
    }
  }
  return '';
}
