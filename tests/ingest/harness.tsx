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
const pickerFolders = query.has('manyfolders')
  ? ['Notes', 'Notes/Deep', ...Array.from({ length: 19_998 }, (_, index) => `Folders/Group ${String(index).padStart(5, '0')}`)]
  : ['Notes', 'Notes/Deep'];
createRoot(document.getElementById('root')!).render(
  <DialogProvider>
    <IngestModal
      isOpen
      folders={pickerFolders}
      visionConfigured={query.has('vision')}
      onClose={() => {}}
      onIngest={(...args) => fixture.calls.push(args)}
      selectFile={pickFile}
      selectFiles={pickFiles}
      selectIngestFolder={pickFolder}
    />
  </DialogProvider>
);
