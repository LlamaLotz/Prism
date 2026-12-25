import React from 'react';
import { createRoot } from 'react-dom/client';
import { IngestModal } from '../../src/components/IngestModal';
import { DialogProvider } from '../../src/components/DialogProvider';
import '../../src/index.css';
const query = new URLSearchParams(location.search);
const fixture = { calls: [] as unknown[][] };
Object.assign(window, { ingestFixture: fixture });
const selection = query.get('select');
const pickedFiles = selection === 'video'
  ? ['/fixtures/interview.mp4']
  : selection === 'mixed'
    ? ['/fixtures/document.pdf', '/fixtures/interview.mp4']
    : selection === 'two'
      ? ['/fixtures/a.pdf', '/fixtures/b.pdf']
      : ['/fixtures/document.pdf'];
const pickFile = async () => pickedFiles[0] ?? null;
const pickFiles = async () => pickedFiles;
const pickFolder = async () => '/fixtures/folder';
createRoot(document.getElementById('root')!).render(
  <DialogProvider>
    <IngestModal
      isOpen
      folders={['Notes', 'Notes/Deep']}
      visionConfigured={query.has('vision')}
      onClose={() => {}}
      onIngest={(...args) => fixture.calls.push(args)}
      selectFile={pickFile}
      selectFiles={pickFiles}
      selectIngestFolder={pickFolder}
    />
  </DialogProvider>
);
