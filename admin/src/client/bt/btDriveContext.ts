import { useOutletContext } from 'react-router-dom';

import type { BtLiveState } from '../../bt/btLive';
import type { BtQuota, BtStatus } from './btApi';

/** What the cloud drive layout shares with its pages. */
export interface BtDriveContext {
  status: BtStatus;
  quota: BtQuota | null;
  live: BtLiveState;
  /** Reloads the storage and traffic figures after a change. */
  reloadQuota: () => void;
}

export function useBtDrive(): BtDriveContext {
  return useOutletContext<BtDriveContext>();
}
