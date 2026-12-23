import { create } from 'zustand';

interface ServerState {
  /** Whether programs can reach the internet. `null` until the server has said so. */
  internet: boolean | null;
}

/** What the server tells everyone who is connected. */
export const useServerStore = create<ServerState>()(() => ({ internet: null }));
