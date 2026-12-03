import { ApiError, apiRequest } from '../api/httpClient';
import { invalidResponse, isRecord, validDate, validText, validUuid } from '../api/responseValidation';

const SETTINGS = '/Admin/Bt/Settings';
const TORRENTS = '/Admin/Bt/Torrents';

export interface BtSpaceSettings {
  clientId: string;
  rootPath: string;
  revision: number;
}

export interface BtSpaceSettingsEnvelope {
  settings: BtSpaceSettings | null;
  encryptionAvailable: boolean;
}

export interface BtSpaceOwner {
  userId: string;
  username: string;
}

export interface BtSpaceTorrent {
  id: string;
  name: string;
  infoHash: string;
  state: string;
  problem: string | null;
  progress: number;
  totalSize: number;
  createdAt: string;
  owners: BtSpaceOwner[];
}

export async function getBtSpaceSettings(signal?: AbortSignal): Promise<BtSpaceSettingsEnvelope> {
  const value = await apiRequest<unknown>(SETTINGS, signal === undefined ? {} : { signal });
  if (!isRecord(value) || typeof value.EncryptionAvailable !== 'boolean') throw invalidResponse('BT settings');
  return {
    settings: value.Settings === null ? null : toSettings(value.Settings),
    encryptionAvailable: value.EncryptionAvailable,
  };
}

export async function saveBtSpaceSettings(clientId: string, rootPath: string, revision: number | null): Promise<BtSpaceSettings> {
  if (!validUuid(clientId)) throw new ApiError(400, 'validation', 'Choose a downloader.');
  const trimmed = rootPath.trim();
  if (trimmed.length === 0) throw new ApiError(400, 'validation', 'A folder is required.');
  return toSettings(await apiRequest<unknown>(SETTINGS, {
    method: 'PUT',
    body: JSON.stringify({ ClientId: clientId, RootPath: trimmed, ...(revision === null ? {} : { Revision: revision }) }),
  }));
}

export async function listBtSpaceTorrents(signal?: AbortSignal): Promise<BtSpaceTorrent[]> {
  const value = await apiRequest<unknown>(TORRENTS, signal === undefined ? {} : { signal });
  if (!isRecord(value) || !Array.isArray(value.Items)) throw invalidResponse('BT torrent list');
  return value.Items.map(toTorrent);
}

export async function removeBtSpaceTorrent(id: string): Promise<void> {
  if (!validUuid(id)) throw new ApiError(400, 'validation', 'Invalid torrent.');
  await apiRequest(`${TORRENTS}/${id}`, { method: 'DELETE' });
}

export async function getBtAccess(userId: string): Promise<boolean> {
  const value = await apiRequest<unknown>(accessPath(userId));
  if (!isRecord(value) || typeof value.Enabled !== 'boolean') throw invalidResponse('BT access');
  return value.Enabled;
}

export async function setBtAccess(userId: string, enabled: boolean): Promise<void> {
  await apiRequest(accessPath(userId), { method: 'PUT', body: JSON.stringify({ Enabled: enabled }) });
}

function accessPath(userId: string): string {
  if (!validUuid(userId)) throw new ApiError(400, 'validation', 'Invalid user.');
  return `/Admin/Bt/Access/${userId}`;
}

function toSettings(value: unknown): BtSpaceSettings {
  if (!isRecord(value)
    || !validUuid(value.ClientId)
    || !validText(value.RootPath, 1024)
    || typeof value.Revision !== 'number' || !Number.isSafeInteger(value.Revision) || value.Revision < 1) {
    throw invalidResponse('BT settings');
  }
  return { clientId: value.ClientId, rootPath: value.RootPath, revision: value.Revision };
}

function toTorrent(value: unknown): BtSpaceTorrent {
  if (!isRecord(value)
    || !validUuid(value.Id)
    || !validText(value.Name, 512)
    || typeof value.InfoHash !== 'string' || !/^[0-9a-f]{40}$/.test(value.InfoHash)
    || typeof value.State !== 'string'
    || !(value.Problem === null || validText(value.Problem, 64))
    || typeof value.Progress !== 'number'
    || typeof value.TotalSize !== 'number'
    || !validDate(value.CreatedAt)
    || !Array.isArray(value.Owners)) {
    throw invalidResponse('BT torrent');
  }
  return {
    id: value.Id,
    name: value.Name,
    infoHash: value.InfoHash,
    state: value.State,
    problem: value.Problem,
    progress: value.Progress,
    totalSize: value.TotalSize,
    createdAt: value.CreatedAt,
    owners: value.Owners.map((owner: unknown) => {
      if (!isRecord(owner) || !validUuid(owner.UserId) || !validText(owner.Username, 256)) {
        throw invalidResponse('BT torrent owner');
      }
      return { userId: owner.UserId, username: owner.Username };
    }),
  };
}
