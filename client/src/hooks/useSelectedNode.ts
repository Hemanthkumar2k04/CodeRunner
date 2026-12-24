import { useState } from 'react';
import { useEditorStore } from '@/stores/useEditorStore';

/** What is chosen in the explorer: what was clicked last, until another file is opened in any other way. */
export function useSelectedNode() {
  const activeFileId = useEditorStore((state) => state.activeFileId);
  const [selectedId, setSelectedId] = useState(activeFileId);
  const [knownId, setKnownId] = useState(activeFileId);
  if (activeFileId !== knownId) {
    setKnownId(activeFileId);
    setSelectedId(activeFileId);
  }
  return [selectedId, setSelectedId] as const;
}
