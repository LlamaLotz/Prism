import React from 'react';
import { Loader2 } from '../icons';

/** A short "working on it" line over a graph canvas that has nothing to show yet. */
export const GraphStatus: React.FC<{ children: React.ReactNode } & React.HTMLAttributes<HTMLDivElement>> = ({
  children,
  ...attributes
}) => (
  <div
    {...attributes}
    role="status"
    className="pointer-events-none absolute left-1/2 top-1/2 z-20 flex -translate-x-1/2 -translate-y-1/2 items-center gap-2 whitespace-nowrap rounded-xl border border-slate-700/70 bg-slate-900/95 px-3.5 py-2 text-[11px] text-slate-300 shadow-lg"
  >
    <Loader2 className="h-3.5 w-3.5 animate-spin text-brand-400" aria-hidden="true" />
    <span>{children}</span>
  </div>
);
