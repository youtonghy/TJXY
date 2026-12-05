import { isRecord, validDate, validText, validUuid } from '../../api/responseValidation';
import type { BtLiveTorrent } from '../../bt/btLive';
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
  uploadRate: number;
  /** Bytes present, from the progress and the size. */
  completedBytes: number;
  totalSize: number;
  createdAt: string;
  completedAt: string | null;
  /** Paused by an administrator. */
  paused: boolean;
  /** Paused because this month's traffic is used up. */
  quotaPaused: boolean;
  overQuota: boolean;
  /** No longer seeding because files nobody links to were deleted. */
  detached: boolean;
}

export interface BtQuota {
  /** `null` means unlimited. */
  quotaBytes: number | null;
  maxActive: number | null;
  usedBytes: number;
  active: number;
  torrents: number;
  /** Monthly traffic quota; `null` means unlimited. */
  trafficQuotaBytes: number | null;
  trafficUsedBytes: number;
  /** First day of next month, when the traffic count starts again. */
  trafficResetsOn: string;
  /** Administrators are not limited. */
  exempt: boolean;
}

export interface BtDailyTraffic {
  day: string;
  downloadedBytes: number;
  uploadedBytes: number;
  streamBytes: number;
}

export interface BtOwnTraffic {
  days: BtDailyTraffic[];
  monthUsedBytes: number;
  quotaBytes: number | null;
  monthStartsOn: string;
  resetsOn: string;
  exempt: boolean;
}

export interface BtSpace {
  usedBytes: number;
  quotaBytes: number | null;
  exempt: boolean;
  kinds: { mediaKind: BtMediaKind; bytes: number; files: number }[];
  torrents: { torrentId: string; name: string; state: BtTorrentState; bytes: number; files: number }[];
}

export interface BtFolderRef {
  id: string;
  name: string;
}

export interface BtFolder extends BtFolderRef {
  parentId: string | null;
}

export interface BtLinkedFile {
  fileId: string;
  torrentId: string;
  torrentName: string;
  torrentState: BtTorrentState;
  mediaKind: BtMediaKind;
  completed: number;
  available: number;
  playable: boolean;
  downloadable: boolean;
  position: BtPosition | null;
}

export interface BtDriveNode {
  id: string;
  parentId: string | null;
  name: string;
  kind: 'Folder' | 'File';
  size: number;
  childCount: number;
  updatedAt: string;
  file: BtLinkedFile | null;
}

export interface BtDriveListing {
  /** `null` at the top level. */
  folder: BtFolderRef | null;
  /** Folders from the top level down to the parent of `folder`. */
  path: BtFolderRef[];
  items: BtDriveNode[];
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
    || !isOptionalCount(value.TrafficQuotaBytes)
    || !isCount(value.TrafficUsedBytes)
    || !isDay(value.TrafficResetsOn)
    || typeof value.Exempt !== 'boolean') {
    throw invalid();
  }
  return {
    quotaBytes: value.QuotaBytes,
    maxActive: value.MaxActive,
    usedBytes: value.UsedBytes,
    active: value.Active,
    torrents: value.Torrents,
    trafficQuotaBytes: value.TrafficQuotaBytes,
    trafficUsedBytes: value.TrafficUsedBytes,
    trafficResetsOn: value.TrafficResetsOn,
    exempt: value.Exempt,
  };
}

/** Tries a failed task again; it goes back to downloading. */
export async function retryBtTorrent(id: string): Promise<BtTorrent> {
  return toTorrent(await btRequest(`/Bt/Torrents/${requireId(id)}/Retry`, { method: 'POST' }));
}

export async function getBtTraffic(days: number): Promise<BtOwnTraffic> {
  const value = await btRequest(`/Bt/Traffic?Days=${String(Math.max(1, Math.min(365, Math.round(days))))}`);
  if (!isRecord(value)
    || !Array.isArray(value.Days)
    || !isCount(value.MonthUsedBytes)
    || !isOptionalCount(value.QuotaBytes)
    || !isDay(value.MonthStartsOn)
    || !isDay(value.ResetsOn)
    || typeof value.Exempt !== 'boolean') {
    throw invalid();
  }
  return {
    days: value.Days.map(toDailyTraffic),
    monthUsedBytes: value.MonthUsedBytes,
    quotaBytes: value.QuotaBytes,
    monthStartsOn: value.MonthStartsOn,
    resetsOn: value.ResetsOn,
    exempt: value.Exempt,
  };
}

export async function getBtSpace(): Promise<BtSpace> {
  const value = await btRequest('/Bt/Space');
  if (!isRecord(value)
    || !isCount(value.UsedBytes)
    || !isOptionalCount(value.QuotaBytes)
    || typeof value.Exempt !== 'boolean'
    || !Array.isArray(value.Kinds)
    || !Array.isArray(value.Torrents)) {
    throw invalid();
  }
  return {
    usedBytes: value.UsedBytes,
    quotaBytes: value.QuotaBytes,
    exempt: value.Exempt,
    kinds: value.Kinds.map((kind: unknown) => {
      if (!isRecord(kind) || !isMediaKind(kind.MediaKind) || !isCount(kind.Bytes) || !isCount(kind.Files)) throw invalid();
      return { mediaKind: kind.MediaKind, bytes: kind.Bytes, files: kind.Files };
    }),
    torrents: value.Torrents.map((torrent: unknown) => {
      if (!isRecord(torrent)
        || !validUuid(torrent.TorrentId)
        || !validText(torrent.Name, 512)
        || !isState(torrent.State)
        || !isCount(torrent.Bytes)
        || !isCount(torrent.Files)) {
        throw invalid();
      }
      return { torrentId: torrent.TorrentId, name: torrent.Name, state: torrent.State, bytes: torrent.Bytes, files: torrent.Files };
    }),
  };
}

/** One folder of the caller's drive; `null` is the top level. */
export async function listBtDrive(parentId: string | null): Promise<BtDriveListing> {
  const query = parentId === null ? '' : `?ParentId=${requireId(parentId)}`;
  const value = await btRequest(`/Bt/Drive/Nodes${query}`);
  if (!isRecord(value) || !Array.isArray(value.Path) || !Array.isArray(value.Items)) throw invalid();
  return {
    folder: value.Folder === null ? null : toFolderRef(value.Folder),
    path: value.Path.map(toFolderRef),
    items: value.Items.map(toNode),
  };
}

/** Every folder of the caller's drive, for choosing where to move entries. */
export async function listBtFolders(): Promise<BtFolder[]> {
  const value = await btRequest('/Bt/Drive/Folders');
  if (!isRecord(value) || !Array.isArray(value.Items)) throw invalid();
  return value.Items.map((item: unknown) => {
    const folder = toFolderRef(item);
    if (!isRecord(item) || !(item.ParentId === null || validUuid(item.ParentId))) throw invalid();
    return { ...folder, parentId: item.ParentId };
  });
}

export async function createBtFolder(parentId: string | null, name: string): Promise<BtFolderRef> {
  const value = await btRequest('/Bt/Drive/Folders', {
    method: 'POST',
    body: JSON.stringify({ ParentId: parentId === null ? null : requireId(parentId), Name: requireName(name) }),
  });
  return toFolderRef(value);
}

/** Renames an entry or moves it; `parentId: null` moves it to the top level. */
export async function updateBtNode(id: string, change: { name?: string; parentId?: string | null }): Promise<void> {
  const body: Record<string, unknown> = {};
  if (change.name !== undefined) body.Name = requireName(change.name);
  if (change.parentId !== undefined) body.ParentId = change.parentId === null ? null : requireId(change.parentId);
  await btRequest(`/Bt/Drive/Nodes/${requireId(id)}`, { method: 'PATCH', body: JSON.stringify(body) });
}

/** Deletes entries (folders with everything inside) from the drive. Files on disk are untouched. */
export async function deleteBtNodes(ids: readonly string[]): Promise<number> {
  const value = await btRequest('/Bt/Drive/Delete', { method: 'POST', body: JSON.stringify({ Ids: ids.map(requireId) }) });
  if (!isRecord(value) || !isCount(value.Deleted)) throw invalid();
  return value.Deleted;
}

/** A short-lived absolute URL that downloads a finished file under its drive name. */
export async function issueBtDownload(fileId: string): Promise<string> {
  const value = await btRequest(`/Bt/Files/${requireId(fileId)}/DownloadTicket`, { method: 'POST' });
  if (!isRecord(value)
    || typeof value.DownloadUrl !== 'string'
    || !value.DownloadUrl.startsWith(`/Bt/Files/${fileId}/Download?`)
    || !validDate(value.ExpiresAt)) {
    throw invalid();
  }
  return resolveApiUrl(value.DownloadUrl);
}

/** Opens the live progress stream of the caller's own torrents. */
export function openBtEvents(signal: AbortSignal): Promise<Response> {
  return clientFetch('/Bt/Events', { headers: { Accept: 'text/event-stream' }, signal });
}

/** Applies a live update to a torrent from the list. */
export function withLive(torrent: BtTorrent, live: BtLiveTorrent | undefined): BtTorrent {
  if (live === undefined || !isState(live.state)) return torrent;
  return {
    ...torrent,
    state: live.state,
    progress: live.progress,
    downloadRate: live.downloadRate,
    uploadRate: live.uploadRate,
    completedBytes: live.completedBytes,
    totalSize: live.totalSize,
    paused: live.paused,
    quotaPaused: live.quotaPaused,
    problem: live.problem,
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
    || !isCount(value.UploadRate)
    || !isCount(value.CompletedBytes)
    || !isCount(value.TotalSize)
    || !validDate(value.CreatedAt)
    || !(value.CompletedAt === null || validDate(value.CompletedAt))
    || typeof value.Paused !== 'boolean'
    || typeof value.QuotaPaused !== 'boolean'
    || typeof value.OverQuota !== 'boolean'
    || typeof value.Detached !== 'boolean') {
    throw invalid();
  }
  return {
    id: value.Id,
    name: value.Name,
    state: value.State,
    problem: value.Problem,
    progress: value.Progress,
    downloadRate: value.DownloadRate,
    uploadRate: value.UploadRate,
    completedBytes: value.CompletedBytes,
    totalSize: value.TotalSize,
    createdAt: value.CreatedAt,
    completedAt: value.CompletedAt,
    paused: value.Paused,
    quotaPaused: value.QuotaPaused,
    overQuota: value.OverQuota,
    detached: value.Detached,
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

function toDailyTraffic(value: unknown): BtDailyTraffic {
  if (!isRecord(value)
    || !isDay(value.Day)
    || !isCount(value.DownloadedBytes)
    || !isCount(value.UploadedBytes)
    || !isCount(value.StreamBytes)) {
    throw invalid();
  }
  return { day: value.Day, downloadedBytes: value.DownloadedBytes, uploadedBytes: value.UploadedBytes, streamBytes: value.StreamBytes };
}

function toFolderRef(value: unknown): BtFolderRef {
  if (!isRecord(value) || !validUuid(value.Id) || !validText(value.Name, 255)) throw invalid();
  return { id: value.Id, name: value.Name };
}

function toNode(value: unknown): BtDriveNode {
  if (!isRecord(value)
    || !validUuid(value.Id)
    || !(value.ParentId === null || validUuid(value.ParentId))
    || !validText(value.Name, 255)
    || !(value.Kind === 'Folder' || value.Kind === 'File')
    || !isCount(value.Size)
    || !isCount(value.ChildCount)
    || !validDate(value.UpdatedAt)) {
    throw invalid();
  }
  return {
    id: value.Id,
    parentId: value.ParentId,
    name: value.Name,
    kind: value.Kind,
    size: value.Size,
    childCount: value.ChildCount,
    updatedAt: value.UpdatedAt,
    file: value.File === null || value.File === undefined ? null : toLinkedFile(value.File),
  };
}

function toLinkedFile(value: unknown): BtLinkedFile {
  if (!isRecord(value)
    || !validUuid(value.FileId)
    || !validUuid(value.TorrentId)
    || !validText(value.TorrentName, 512)
    || !isState(value.TorrentState)
    || !isMediaKind(value.MediaKind)
    || !isCount(value.Completed)
    || !isCount(value.Available)
    || typeof value.Playable !== 'boolean'
    || typeof value.Downloadable !== 'boolean') {
    throw invalid();
  }
  return {
    fileId: value.FileId,
    torrentId: value.TorrentId,
    torrentName: value.TorrentName,
    torrentState: value.TorrentState,
    mediaKind: value.MediaKind,
    completed: value.Completed,
    available: value.Available,
    playable: value.Playable,
    downloadable: value.Downloadable,
    position: value.Position === null || value.Position === undefined ? null : toPosition(value.Position),
  };
}

function isMediaKind(value: unknown): value is BtMediaKind {
  return btMediaKinds.includes(value as BtMediaKind);
}

function isDay(value: unknown): value is string {
  return typeof value === 'string' && /^\d{4}-\d{2}-\d{2}$/u.test(value);
}

function requireName(name: string): string {
  const trimmed = name.trim();
  const forbidden = Array.from(trimmed).some((character) => character === '/' || character === '\\' || (character.codePointAt(0) ?? 0) < 0x20 || character === '\u007f');
  if (trimmed.length === 0 || Array.from(trimmed).length > 255 || forbidden || trimmed === '.' || trimmed === '..') {
    throw new BtApiError(400, 'validation', 'InvalidName');
  }
  return trimmed;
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
