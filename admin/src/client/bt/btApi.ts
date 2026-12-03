import { isRecord, validDate, validText, validUuid } from '../../api/responseValidation';
import { resolveApiUrl } from '../api/apiBase';
import { ClientApiError, clientFetch } from '../api/clientApi';

/** Matches the server limit for uploaded `.torrent` files. */
export const MAX_TORRENT_FILE_BYTES = 2 * 1024 * 1024;

export const btTorrentStates = ['Downloading', 'Completed', 'Failed', 'Missing', 'Removing'] as const;
export type BtTorrentState = typeof btTorrentStates[number];
export const btMediaKinds = ['Video', 'Audio', 'Other'] as const;
export type BtMediaKind = typeof btMediaKinds[number];

export interface BtStatus {
  enabled: boolean;
  configured: boolean;
}

export interface BtTorrent {
  id: string;
  name: string;
  state: BtTorrentState;
  problem: string | null;
  progress: number;
  downloadRate: number;
  totalSize: number;
  createdAt: string;
  completedAt: string | null;
  paused: boolean;
  overQuota: boolean;
}

export interface BtQuota {
  /** `null` means unlimited. */
  quotaBytes: number | null;
  maxActive: number | null;
  usedBytes: number;
  active: number;
  torrents: number;
  /** Administrators are not limited. */
  exempt: boolean;
}

export interface BtPosition {
  positionTicks: number;
  durationTicks: number | null;
  played: boolean;
}

export interface BtStream {
  url: string;
  /** Set while the torrent downloads: whether the downloader fetches pieces in order. */
  sequentialDownload: boolean | null;
}

export interface BtFile {
  id: string;
  path: string;
  size: number;
  mediaKind: BtMediaKind;
  /** Bytes downloaded so far. */
  completed: number;
  /** Bytes from the start of the file that can be played now. */
  available: number;
  playable: boolean;
  position: BtPosition | null;
}

export type BtSource = { magnetUri: string } | { torrentFile: File };

/** An API failure carrying the server's stable error code, when it sent one. */
export class BtApiError extends ClientApiError {
  constructor(status: number, kind: ClientApiError['kind'], public readonly code: string | null) {
    super(status, kind);
    this.name = 'BtApiError';
  }
}

export async function getBtStatus(): Promise<BtStatus> {
  const value = await btRequest('/Bt/Status');
  if (!isRecord(value) || typeof value.Enabled !== 'boolean' || typeof value.Configured !== 'boolean') {
    throw invalid();
  }
  return { enabled: value.Enabled, configured: value.Configured };
}

export async function listBtTorrents(): Promise<BtTorrent[]> {
  const value = await btRequest('/Bt/Torrents');
  if (!isRecord(value) || !Array.isArray(value.Items)) throw invalid();
  return value.Items.map(toTorrent);
}

export async function addBtTorrent(source: BtSource): Promise<{ torrent: BtTorrent; duplicate: boolean }> {
  const body = 'magnetUri' in source
    ? { MagnetUri: requireMagnet(source.magnetUri) }
    : { TorrentFile: await encodeTorrentFile(source.torrentFile) };
  const value = await btRequest('/Bt/Torrents', { method: 'POST', body: JSON.stringify(body) });
  if (!isRecord(value) || typeof value.Duplicate !== 'boolean') throw invalid();
  return { torrent: toTorrent(value.Torrent), duplicate: value.Duplicate };
}

export async function removeBtTorrent(id: string): Promise<void> {
  await btRequest(`/Bt/Torrents/${requireId(id)}`, { method: 'DELETE' });
}

export async function getBtTorrentFiles(id: string): Promise<{ torrent: BtTorrent; files: BtFile[] }> {
  const value = await btRequest(`/Bt/Torrents/${requireId(id)}/Files`);
  if (!isRecord(value) || !Array.isArray(value.Items)) throw invalid();
  return { torrent: toTorrent(value.Torrent), files: value.Items.map(toFile) };
}

export async function getBtQuota(): Promise<BtQuota> {
  const value = await btRequest('/Bt/Quota');
  if (!isRecord(value)
    || !isOptionalCount(value.QuotaBytes)
    || !isOptionalCount(value.MaxActive)
    || !isCount(value.UsedBytes)
    || !isCount(value.Active)
    || !isCount(value.Torrents)
    || typeof value.Exempt !== 'boolean') {
    throw invalid();
  }
  return {
    quotaBytes: value.QuotaBytes,
    maxActive: value.MaxActive,
    usedBytes: value.UsedBytes,
    active: value.Active,
    torrents: value.Torrents,
    exempt: value.Exempt,
  };
}

/** Issues a short-lived ticket and returns an absolute stream URL that needs no other credential. */
export async function issueBtStream(fileId: string): Promise<BtStream> {
  const value = await btRequest(`/Bt/Files/${requireId(fileId)}/PlaybackTicket`, { method: 'POST' });
  if (!isRecord(value)
    || typeof value.StreamUrl !== 'string'
    || !value.StreamUrl.startsWith(`/Bt/Files/${fileId}/stream?`)
    || !validDate(value.ExpiresAt)
    || !(value.SequentialDownload === undefined || value.SequentialDownload === null || typeof value.SequentialDownload === 'boolean')) {
    throw invalid();
  }
  return { url: resolveApiUrl(value.StreamUrl), sequentialDownload: value.SequentialDownload ?? null };
}

/** Remembers where playback stopped. Positions near the end mark the file as watched. */
export async function saveBtPosition(fileId: string, positionTicks: number, durationTicks: number | null, init: RequestInit = {}): Promise<BtPosition> {
  const value = await btRequest(`/Bt/Files/${requireId(fileId)}/Position`, {
    ...init,
    method: 'PUT',
    body: JSON.stringify({
      PositionTicks: Math.max(0, Math.round(positionTicks)),
      DurationTicks: durationTicks === null ? null : Math.max(0, Math.round(durationTicks)),
    }),
  });
  return toPosition(value);
}

async function btRequest(path: string, init: RequestInit = {}): Promise<unknown> {
  const response = await clientFetch(path, init);
  if (response.status === 204) return undefined;
  let body: unknown;
  try { body = await response.json(); } catch { body = undefined; }
  if (!response.ok) {
    const code = isRecord(body) && typeof body.Code === 'string' ? body.Code : null;
    throw new BtApiError(response.status, errorKind(response.status), code);
  }
  if (body === undefined) throw invalid();
  return body;
}

function errorKind(status: number): ClientApiError['kind'] {
  if (status === 401) return 'authentication';
  if (status === 403) return 'authorization';
  if (status === 404) return 'not-found';
  if (status === 400 || status === 422) return 'validation';
  if (status >= 500) return 'unavailable';
  return 'unexpected';
}

function toTorrent(value: unknown): BtTorrent {
  if (!isRecord(value)
    || !validUuid(value.Id)
    || !validText(value.Name, 512)
    || !isState(value.State)
    || !(value.Problem === null || validText(value.Problem, 64))
    || typeof value.Progress !== 'number' || value.Progress < 0 || value.Progress > 1
    || !isCount(value.DownloadRate)
    || !isCount(value.TotalSize)
    || !validDate(value.CreatedAt)
    || !(value.CompletedAt === null || validDate(value.CompletedAt))
    || typeof value.Paused !== 'boolean'
    || typeof value.OverQuota !== 'boolean') {
    throw invalid();
  }
  return {
    id: value.Id,
    name: value.Name,
    state: value.State,
    problem: value.Problem,
    progress: value.Progress,
    downloadRate: value.DownloadRate,
    totalSize: value.TotalSize,
    createdAt: value.CreatedAt,
    completedAt: value.CompletedAt,
    paused: value.Paused,
    overQuota: value.OverQuota,
  };
}

function toFile(value: unknown): BtFile {
  if (!isRecord(value)
    || !validUuid(value.Id)
    || !validText(value.Path, 2048)
    || !isCount(value.Size)
    || !btMediaKinds.includes(value.MediaKind as BtMediaKind)
    || !isCount(value.Completed)
    || !isCount(value.Available)
    || typeof value.Playable !== 'boolean') {
    throw invalid();
  }
  return {
    id: value.Id,
    path: value.Path,
    size: value.Size,
    mediaKind: value.MediaKind as BtMediaKind,
    completed: value.Completed,
    available: value.Available,
    playable: value.Playable,
    position: value.Position === null ? null : toPosition(value.Position),
  };
}

function toPosition(value: unknown): BtPosition {
  if (!isRecord(value)
    || !isCount(value.PositionTicks)
    || !isOptionalCount(value.DurationTicks)
    || typeof value.Played !== 'boolean') {
    throw invalid();
  }
  return { positionTicks: value.PositionTicks, durationTicks: value.DurationTicks, played: value.Played };
}

function isState(value: unknown): value is BtTorrentState {
  return btTorrentStates.includes(value as BtTorrentState);
}

function isCount(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}

function isOptionalCount(value: unknown): value is number | null {
  return value === null || isCount(value);
}

function requireId(id: string): string {
  if (!validUuid(id)) throw new BtApiError(400, 'validation', null);
  return id;
}

function requireMagnet(value: string): string {
  const trimmed = value.trim();
  if (!trimmed.toLowerCase().startsWith('magnet:?')) throw new BtApiError(400, 'validation', 'InvalidTorrent');
  return trimmed;
}

async function encodeTorrentFile(file: File): Promise<string> {
  if (file.size === 0 || file.size > MAX_TORRENT_FILE_BYTES) {
    throw new BtApiError(400, 'validation', 'InvalidTorrent');
  }
  const bytes = new Uint8Array(await file.arrayBuffer());
  let binary = '';
  const chunk = 0x8000;
  for (let offset = 0; offset < bytes.length; offset += chunk) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + chunk));
  }
  return btoa(binary);
}

function invalid(): ClientApiError {
  return new ClientApiError(200, 'invalid-response');
}
