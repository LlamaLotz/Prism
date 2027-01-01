/**
 * What is not saved yet in study materials, kept for this run of the app.
 * One rule: edits stay until they are saved or discarded, also when the view
 * is closed or the vault changes; closing the app asks first.
 */
export interface MaterialDraft {
  body: Record<string, any>;
  title: string;
  /** The revision the edit started from; the backend refuses a stale one. */
  version: number;
  undo: ((body: any) => any)[];
}
export interface QuizRun { version: number; answers: Record<number, number>; index: number; retry: number[] | null }

export const materialDrafts = new Map<string, MaterialDraft>();
export const quizRuns = new Map<string, QuizRun>();
export const materialKey = (vaultPath: string, id: string) => `${vaultPath}\0${id}`;
export const hasUnsavedMaterials = () => materialDrafts.size > 0;
export function forgetMaterial(vaultPath: string, id: string) {
  materialDrafts.delete(materialKey(vaultPath, id));
  quizRuns.delete(materialKey(vaultPath, id));
}
