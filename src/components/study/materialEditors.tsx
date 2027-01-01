import { memo } from 'react';
import type { StudySource } from '../../services/study';
import { PrismButton } from '../glisse';
import { CitationChips } from './CitationChips';

export const newId = () => crypto.randomUUID();
export type Body = Record<string, any>;
export type Change = (change: (body: Body) => Body) => void;
/** A change that can be taken back: `restore` goes on the undo list. */
export type Remove = (apply: (body: Body) => Body, restore: (body: Body) => Body) => void;

export const moved = <T,>(list: T[], index: number, delta: number): T[] => {
  const to = index + delta;
  if (to < 0 || to >= list.length) return list;
  const next = [...list];
  [next[index], next[to]] = [next[to], next[index]];
  return next;
};
export const inserted = <T,>(list: T[], index: number, item: T): T[] => [...list.slice(0, index), item, ...list.slice(index)];
export const removed = <T,>(list: T[], index: number): T[] => list.filter((_, i) => i !== index);

/** Replaces one entry of a list in the body; the others keep their identity. */
const patch = (key: string, index: number, next: (item: any) => any) => (body: Body): Body =>
  ({ ...body, [key]: body[key].map((item: any, i: number) => (i === index ? next(item) : item)) });

export const removeItem = (remove: Remove, key: string, index: number, item: unknown) => remove(
  (body) => ({ ...body, [key]: removed(body[key], index) }),
  (body) => ({ ...body, [key]: inserted(body[key], index, item) }),
);

/** The correct answer follows its option. */
export function moveOption(question: any, index: number, delta: number) {
  const to = index + delta;
  if (to < 0 || to >= question.options.length) return question;
  const answer = question.answer === index ? to : question.answer === to ? index : question.answer;
  return { ...question, options: moved(question.options, index, delta), answer };
}
/** Deleting the correct option leaves no answer, which the backend asks for. */
export const deleteOption = (question: any, index: number) => ({
  ...question,
  options: removed(question.options, index),
  answer: question.answer === index ? -1 : question.answer > index ? question.answer - 1 : question.answer,
});
export const restoreOption = (question: any, index: number, option: string, wasAnswer: boolean) => ({
  ...question,
  options: inserted(question.options, index, option),
  answer: wasAnswer ? index : question.answer >= index ? question.answer + 1 : question.answer,
});

interface EntryProps {
  index: number;
  count: number;
  error: string;
  change: Change;
  remove: Remove;
  sources: StudySource[];
  onSource: (id: string) => void;
}

function EntryActions({ listKey, name, item, index, count, change, remove }: Pick<EntryProps, 'index' | 'count' | 'change' | 'remove'> & { listKey: string; name: string; item: unknown }) {
  const move = (delta: number) => change((body) => ({ ...body, [listKey]: moved(body[listKey], index, delta) }));
  return (
    <div className="study-slide-edit-actions">
      <PrismButton type="button" disabled={index === 0} onClick={() => move(-1)}>Move {name} up</PrismButton>
      <PrismButton type="button" disabled={index >= count - 1} onClick={() => move(1)}>Move {name} down</PrismButton>
      <PrismButton type="button" onClick={() => removeItem(remove, listKey, index, item)}>Delete {name}</PrismButton>
    </div>
  );
}

const Fault = ({ error }: { error: string }) => (error ? <p role="alert" className="study-edit-error">{error}</p> : null);

export const QuestionEditor = memo(function QuestionEditor({ question: q, ...entry }: EntryProps & { question: any }) {
  const { index, change, remove, error } = entry;
  const edit = (next: (question: any) => any) => change(patch('questions', index, next));
  const deleteAt = (j: number) => remove(
    patch('questions', index, (question) => deleteOption(question, j)),
    patch('questions', index, (question) => restoreOption(question, j, q.options[j], q.answer === j)),
  );
  return (
    <fieldset data-entry={index}>
      <legend>{index + 1}. <input aria-label={`Question ${index + 1}`} value={q.question} onChange={(e) => edit((row) => ({ ...row, question: e.target.value }))} /></legend>
      <Fault error={error} />
      {q.options.map((option: string, j: number) => (
        <div key={j} className="study-option-edit">
          <label className="study-choice" data-selected={q.answer === j}>
            <input type="radio" name={`question-${index}`} checked={q.answer === j} onChange={() => edit((row) => ({ ...row, answer: j }))} />
            <span className="study-option-letter">{String.fromCharCode(65 + j)}.</span>
            <input aria-label={`Question ${index + 1} option ${j + 1}`} value={option} onChange={(e) => edit((row) => ({ ...row, options: row.options.map((o: string, k: number) => (j === k ? e.target.value : o)) }))} />
          </label>
          <button type="button" aria-label={`Move option ${j + 1} up`} title="Move up" disabled={j === 0} onClick={() => edit((row) => moveOption(row, j, -1))}>↑</button>
          <button type="button" aria-label={`Move option ${j + 1} down`} title="Move down" disabled={j >= q.options.length - 1} onClick={() => edit((row) => moveOption(row, j, 1))}>↓</button>
          <button type="button" aria-label={`Delete option ${j + 1}`} title="Delete option" disabled={q.options.length <= 2} onClick={() => deleteAt(j)}>×</button>
        </div>
      ))}
      <PrismButton type="button" disabled={q.options.length >= 6} onClick={() => edit((row) => ({ ...row, options: [...row.options, ''] }))}>Add option</PrismButton>
      <textarea aria-label={`Explanation ${index + 1}`} value={q.explanation} onChange={(e) => edit((row) => ({ ...row, explanation: e.target.value }))} />
      <CitationChips sourceIds={q.sourceIds} sources={entry.sources} onSource={entry.onSource} />
      <EntryActions {...entry} listKey="questions" name="question" item={q} />
    </fieldset>
  );
});

export const CardEditor = memo(function CardEditor({ card, ...entry }: EntryProps & { card: any }) {
  const { index, change, error } = entry;
  const edit = (field: string, value: string) => change(patch('cards', index, (row) => ({ ...row, [field]: value })));
  return (
    <fieldset data-entry={index}>
      <legend>Card {index + 1}</legend>
      <Fault error={error} />
      <label>Front<textarea value={card.front} onChange={(e) => edit('front', e.target.value)} /></label>
      <label>Back<textarea value={card.back} onChange={(e) => edit('back', e.target.value)} /></label>
      <CitationChips sourceIds={card.sourceIds} sources={entry.sources} onSource={entry.onSource} />
      <EntryActions {...entry} listKey="cards" name="card" item={card} />
    </fieldset>
  );
});

export const RowEditor = memo(function RowEditor({ row, ...entry }: EntryProps & { row: any }) {
  const { index, count, change, remove, error } = entry;
  const move = (delta: number) => change((body) => ({ ...body, rows: moved(body.rows, index, delta) }));
  return (
    <tr data-entry={index}>
      {row.cells.map((cell: string | null, i: number) => (
        <td key={i}><input aria-label={`Row ${index + 1} column ${i + 1}`} value={cell ?? ''} onChange={(e) => change(patch('rows', index, (current) => ({ ...current, cells: current.cells.map((c: string, j: number) => (i === j ? e.target.value : c)) })))} /></td>
      ))}
      <td><CitationChips sourceIds={row.sourceIds} sources={entry.sources} onSource={entry.onSource} /></td>
      <td className="study-row-actions">
        <button type="button" aria-label={`Move row ${index + 1} up`} title="Move up" disabled={index === 0} onClick={() => move(-1)}>↑</button>
        <button type="button" aria-label={`Move row ${index + 1} down`} title="Move down" disabled={index >= count - 1} onClick={() => move(1)}>↓</button>
        <button type="button" aria-label={`Delete row ${index + 1}`} title="Delete row" onClick={() => removeItem(remove, 'rows', index, row)}>×</button>
        <Fault error={error} />
      </td>
    </tr>
  );
});

export function addColumn(body: Body): Body {
  return { ...body, columns: [...body.columns, `Column ${body.columns.length + 1}`], rows: body.rows.map((row: any) => ({ ...row, cells: [...row.cells, null] })) };
}
export function moveColumn(body: Body, index: number, delta: number): Body {
  return { ...body, columns: moved(body.columns, index, delta), rows: body.rows.map((row: any) => ({ ...row, cells: moved(row.cells, index, delta) })) };
}
export function deleteColumn(remove: Remove, body: Body, index: number) {
  // Rows get an id here so the cells find their row again after other edits.
  const rows = body.rows.map((row: any) => (row.id ? row : { ...row, id: newId() }));
  const cells = new Map<string, unknown>(rows.map((row: any) => [row.id, row.cells[index]]));
  remove(
    (current) => ({
      ...current,
      columns: removed(current.columns, index),
      rows: rows.map((row: any) => ({ ...row, cells: removed(row.cells, index) })),
    }),
    (current) => ({
      ...current,
      columns: inserted(current.columns, index, body.columns[index]),
      rows: current.rows.map((row: any) => ({ ...row, cells: inserted(row.cells, index, cells.get(row.id) ?? null) })),
    }),
  );
}

/** Long lists are drawn a page at a time, so typing stays quick. */
export function Pager({ page, size, total, onPage }: { page: number; size: number; total: number; onPage: (page: number) => void }) {
  if (total <= size) return null;
  return (
    <div className="study-pager">
      <PrismButton type="button" disabled={page === 0} onClick={() => onPage(page - 1)}>Previous {size}</PrismButton>
      <span>{page * size + 1} to {Math.min(total, (page + 1) * size)} of {total}</span>
      <PrismButton type="button" disabled={(page + 1) * size >= total} onClick={() => onPage(page + 1)}>Next {size}</PrismButton>
    </div>
  );
}
