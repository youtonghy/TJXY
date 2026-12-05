import { ApiError, apiRequest, mediaBrowserTokenHeader } from '../api/httpClient';
import { desktopAwareFetch, getApiBaseUrl, isDesktopShell, resolveApiUrl } from '../client/api/apiBase';
import { invalidResponse, isRecord, validDate, validText, validUuid } from '../api/responseValidation';
import type { BtLiveTorrent } from './btLive';

const BASE = '/Admin/Bt';
const HASH = /^[0-9a-f]{40}$/;

export const btStates = ['Downloading', 'Completed', 'Failed', 'Missing', 'Removing'] as const;
export type BtState = typeof btStates[number];

export interface BtDefaults {
  /** Storage quota per user in bytes; `null` is unlimited. */
  quotaBytes: number | null;
  maxActive: number | null;
  /** Speed limits for new torrents in bytes per second; `null` is unlimited. */
  downloadLimit: number | null;
  uploadLimit: number | null;
  /** Monthly traffic quota per user in bytes; `null` is unlimited. */
  trafficQuotaBytes: number | null;
}

export interface BtPolicy {
  /** Seconds between live progress updates, 1 to 5. */
  liveIntervalSeconds: number;
  /** Days files nobody links to are kept before they are deleted, 0 to 365. */
  cleanupGraceDays: number;
}

export interface BtSpaceSettings {
  clientId: string;
  rootPath: string;
  revision: number;
  defaults: BtDefaults;
  policy: BtPolicy;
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
  state: BtState;
  problem: string | null;
  clientState: string | null;
  progress: number;
  totalSize: number;
  downloadRate: number;
  uploadRate: number;
  downloadedBytes: number;
  uploadedBytes: number;
  ratio: number | null;
  paused: boolean;
  /** Paused because every owner used up this month's traffic. */
  quotaPaused: boolean;
  overQuota: boolean;
  /** No longer seeding because files nobody links to were deleted. */
  detached: boolean;
  sequential: boolean;
  downloadLimit: number | null;
  uploadLimit: number | null;
  createdAt: string;
  owners: BtSpaceOwner[];
}

export interface BtSpaceFile {
  id: string;
  path: string;
  size: number;
  mediaKind: string;
  completed: number;
  available: number;
}

export interface BtOrphan {
  infoHash: string;
  size: number;
  sizeTruncated: boolean;
  modifiedAt: string | null;
}

export interface BtOrphanList {
  rootPath: string | null;
  writable: boolean;
  items: BtOrphan[];
}

export interface BtDailyTraffic {
  day: string;
  downloadedBytes: number;
  uploadedBytes: number;
  streamBytes: number;
}

export interface BtUserTraffic {
  userId: string;
  username: string | null;
  streamBytes: number;
  /** The user's share of what their downloads fetched. */
  downloadedBytes: number;
  uploadedBytes: number;
}

export interface BtTraffic {
  days: BtDailyTraffic[];
  users: BtUserTraffic[];
}

export interface BtOverview {
  stateCounts: Partial<Record<BtState, number>>;
  totalSize: number;
  downloadRate: number;
  uploadRate: number;
  disk: { availableBytes: number; totalBytes: number } | null;
  traffic: BtTraffic;
  /** Bytes released by every user and waiting for the cleanup. */
  pendingCleanupBytes: number;
}

export interface BtCleanupTorrent {
  torrentId: string;
  name: string;
  infoHash: string;
  size: number;
  releasedAt: string;
  dueAt: string;
}

export interface BtCleanupFile {
  fileId: string;
  torrentId: string;
  torrentName: string;
  path: string;
  size: number;
  unreferencedAt: string;
  dueAt: string;
}

export interface BtCleanupReport {
  graceDays: number;
  totalBytes: number;
  torrents: BtCleanupTorrent[];
  files: BtCleanupFile[];
}

export interface BtUserSummary {
  userId: string;
  username: string;
  isAdmin: boolean;
  disabled: boolean;
  enabled: boolean;
  quotaOverride: number | null;
  maxActiveOverride: number | null;
  effectiveQuotaBytes: number | null;
  effectiveMaxActive: number | null;
  trafficQuotaOverride: number | null;
  effectiveTrafficQuotaBytes: number | null;
  /** Traffic counted against the quota this month. */
  trafficUsedBytes: number;
  usedBytes: number;
  active: number;
  torrents: number;
  streamBytes30Days: number;
}

export interface BtUserDetail {
  userId: string;
  enabled: boolean;
  quotaOverride: number | null;
  maxActiveOverride: number | null;
  trafficQuotaOverride: number | null;
  usedBytes: number;
  active: number;
  torrents: number;
  trafficUsedBytes: number;
}

/** A user's own limits; `null` fields use the defaults. */
export interface BtUserLimits {
  quotaBytes: number | null;
  maxActive: number | null;
  trafficQuotaBytes: number | null;
}

export interface BtTorrentFilter {
  state?: BtState | '';
  userId?: string;
  search?: string;
}

interface Init { signal?: AbortSignal }

function init(signal?: AbortSignal): Init {
  return signal === undefined ? {} : { signal };
}

export async function getBtSpaceSettings(signal?: AbortSignal): Promise<BtSpaceSettingsEnvelope> {
  const value = await apiRequest<unknown>(`${BASE}/Settings`, init(signal));
  if (!isRecord(value) || typeof value.EncryptionAvailable !== 'boolean') throw invalidResponse('BT settings');
  return {
    settings: value.Settings === null ? null : toSettings(value.Settings),
    encryptionAvailable: value.EncryptionAvailable,
  };
}

export async function saveBtSpaceSettings(
  clientId: string,
  rootPath: string,
  defaults: BtDefaults,
  policy: BtPolicy,
  revision: number | null,
): Promise<BtSpaceSettings> {
  if (!validUuid(clientId)) throw new ApiError(400, 'validation', 'Choose a downloader.');
  const trimmed = rootPath.trim();
  if (trimmed.length === 0) throw new ApiError(400, 'validation', 'A folder is required.');
  return toSettings(await apiRequest<unknown>(`${BASE}/Settings`, {
    method: 'PUT',
    body: JSON.stringify({
      ClientId: clientId,
      RootPath: trimmed,
      DefaultQuotaBytes: defaults.quotaBytes,
      DefaultMaxActive: defaults.maxActive,
      DefaultDownloadLimit: defaults.downloadLimit,
      DefaultUploadLimit: defaults.uploadLimit,
      DefaultTrafficQuotaBytes: defaults.trafficQuotaBytes,
      LiveIntervalSeconds: policy.liveIntervalSeconds,
      CleanupGraceDays: policy.cleanupGraceDays,
      ...(revision === null ? {} : { Revision: revision }),
    }),
  }));
}

export async function getBtOverview(signal?: AbortSignal): Promise<BtOverview> {
  const value = await apiRequest<unknown>(`${BASE}/Overview`, init(signal));
  if (!isRecord(value)
    || !isRecord(value.StateCounts)
    || !isCount(value.TotalSize)
    || !isCount(value.DownloadRate)
    || !isCount(value.UploadRate)
    || !(value.Disk === null || (isRecord(value.Disk) && isCount(value.Disk.AvailableBytes) && isCount(value.Disk.TotalBytes)))
    || !isCount(value.PendingCleanupBytes)) {
    throw invalidResponse('BT overview');
  }
  const stateCounts: Partial<Record<BtState, number>> = {};
  for (const state of btStates) {
    const count = value.StateCounts[state];
    if (count !== undefined) {
      if (!isCount(count)) throw invalidResponse('BT overview');
      stateCounts[state] = count;
    }
  }
  return {
    stateCounts,
    totalSize: value.TotalSize,
    downloadRate: value.DownloadRate,
    uploadRate: value.UploadRate,
    disk: value.Disk === null ? null : { availableBytes: value.Disk.AvailableBytes as number, totalBytes: value.Disk.TotalBytes as number },
    traffic: toTraffic(value.Traffic),
    pendingCleanupBytes: value.PendingCleanupBytes,
  };
}

export async function getBtCleanup(signal?: AbortSignal): Promise<BtCleanupReport> {
  const value = await apiRequest<unknown>(`${BASE}/Cleanup`, init(signal));
  if (!isRecord(value)
    || !isCount(value.GraceDays)
    || !isCount(value.TotalBytes)
    || !Array.isArray(value.Torrents)
    || !Array.isArray(value.Files)) {
    throw invalidResponse('BT cleanup');
  }
  return {
    graceDays: value.GraceDays,
    totalBytes: value.TotalBytes,
    torrents: value.Torrents.map((item: unknown) => {
      if (!isRecord(item)
        || !validUuid(item.TorrentId)
        || !validText(item.Name, 512)
        || typeof item.InfoHash !== 'string' || !HASH.test(item.InfoHash)
        || !isCount(item.Size)
        || !validDate(item.ReleasedAt)
        || !validDate(item.DueAt)) {
        throw invalidResponse('BT cleanup torrent');
      }
      return { torrentId: item.TorrentId, name: item.Name, infoHash: item.InfoHash, size: item.Size, releasedAt: item.ReleasedAt, dueAt: item.DueAt };
    }),
    files: value.Files.map((item: unknown) => {
      if (!isRecord(item)
        || !validUuid(item.FileId)
        || !validUuid(item.TorrentId)
        || !validText(item.TorrentName, 512)
        || !validText(item.Path, 2048)
        || !isCount(item.Size)
        || !validDate(item.UnreferencedAt)
        || !validDate(item.DueAt)) {
        throw invalidResponse('BT cleanup file');
      }
      return {
        fileId: item.FileId,
        torrentId: item.TorrentId,
        torrentName: item.TorrentName,
        path: item.Path,
        size: item.Size,
        unreferencedAt: item.UnreferencedAt,
        dueAt: item.DueAt,
      };
    }),
  };
}

/** Deletes everything waiting for the cleanup now, ignoring the grace period. */
export async function runBtCleanup(): Promise<{ removedTorrents: number; purgedFiles: number }> {
  const value = await apiRequest<unknown>(`${BASE}/Cleanup/Run`, { method: 'POST' });
  if (!isRecord(value) || !isCount(value.RemovedTorrents) || !isCount(value.PurgedFiles)) throw invalidResponse('BT cleanup run');
  return { removedTorrents: value.RemovedTorrents, purgedFiles: value.PurgedFiles };
}

/** Applies a live update to a torrent from the list. */
export function withAdminLive(torrent: BtSpaceTorrent, live: BtLiveTorrent | undefined): BtSpaceTorrent {
  if (live === undefined || !btStates.includes(live.state as BtState)) return torrent;
  return {
    ...torrent,
    state: live.state as BtState,
    progress: live.progress,
    downloadRate: live.downloadRate,
    uploadRate: live.uploadRate,
    totalSize: live.totalSize,
    paused: live.paused,
    quotaPaused: live.quotaPaused,
    problem: live.problem,
  };
}

/** Opens the live progress stream of every torrent. */
export async function openBtAdminEvents(signal: AbortSignal): Promise<Response> {
  const origin = getApiBaseUrl() || (isDesktopShell() ? '' : window.location.origin);
  if (!origin) throw new ApiError(0, 'network', 'The server could not be reached.');
  return desktopAwareFetch(resolveApiUrl(`${BASE}/Events`, origin), {
    credentials: 'include',
    headers: { Accept: 'text/event-stream', Authorization: mediaBrowserTokenHeader() },
    signal,
  });
}

export async function listBtSpaceTorrents(filter: BtTorrentFilter = {}, signal?: AbortSignal): Promise<BtSpaceTorrent[]> {
  const query = new URLSearchParams();
  if (filter.state !== undefined && filter.state !== '') query.set('State', filter.state);
  if (filter.userId !== undefined && filter.userId !== '') query.set('UserId', requireUuid(filter.userId));
  const search = filter.search?.trim() ?? '';
  if (search !== '') query.set('Search', search.slice(0, 200));
  const suffix = query.size === 0 ? '' : `?${query.toString()}`;
  const value = await apiRequest<unknown>(`${BASE}/Torrents${suffix}`, init(signal));
  if (!isRecord(value) || !Array.isArray(value.Items)) throw invalidResponse('BT torrent list');
  return value.Items.map(toTorrent);
}

export async function removeBtSpaceTorrent(id: string): Promise<void> {
  await apiRequest(`${BASE}/Torrents/${requireUuid(id)}`, { method: 'DELETE' });
}

export async function removeBtSpaceOwner(id: string, userId: string): Promise<void> {
  await apiRequest(`${BASE}/Torrents/${requireUuid(id)}/Owners/${requireUuid(userId)}`, { method: 'DELETE' });
}

export async function setBtSpacePaused(id: string, paused: boolean): Promise<BtSpaceTorrent> {
  const action = paused ? 'Pause' : 'Resume';
  return toTorrent(await apiRequest<unknown>(`${BASE}/Torrents/${requireUuid(id)}/${action}`, { method: 'POST' }));
}

export async function setBtSpaceLimits(id: string, downloadLimit: number | null, uploadLimit: number | null): Promise<BtSpaceTorrent> {
  return toTorrent(await apiRequest<unknown>(`${BASE}/Torrents/${requireUuid(id)}/Limits`, {
    method: 'PUT',
    body: JSON.stringify({ DownloadLimit: downloadLimit, UploadLimit: uploadLimit }),
  }));
}

export async function getBtSpaceFiles(id: string, signal?: AbortSignal): Promise<{ torrent: BtSpaceTorrent; files: BtSpaceFile[] }> {
  const value = await apiRequest<unknown>(`${BASE}/Torrents/${requireUuid(id)}/Files`, init(signal));
  if (!isRecord(value) || !Array.isArray(value.Items)) throw invalidResponse('BT files');
  return { torrent: toTorrent(value.Torrent), files: value.Items.map(toFile) };
}

export async function listBtOrphans(signal?: AbortSignal): Promise<BtOrphanList> {
  const value = await apiRequest<unknown>(`${BASE}/Orphans`, init(signal));
  if (!isRecord(value)
    || !(value.RootPath === null || validText(value.RootPath, 1024))
    || typeof value.Writable !== 'boolean'
    || !Array.isArray(value.Items)) {
    throw invalidResponse('BT orphan list');
  }
  return {
    rootPath: value.RootPath,
    writable: value.Writable,
    items: value.Items.map((item: unknown) => {
      if (!isRecord(item)
        || typeof item.InfoHash !== 'string' || !HASH.test(item.InfoHash)
        || !isCount(item.Size)
        || typeof item.SizeTruncated !== 'boolean'
        || !(item.ModifiedAt === null || validDate(item.ModifiedAt))) {
        throw invalidResponse('BT orphan');
      }
      return { infoHash: item.InfoHash, size: item.Size, sizeTruncated: item.SizeTruncated, modifiedAt: item.ModifiedAt };
    }),
  };
}

export async function deleteBtOrphan(infoHash: string): Promise<void> {
  if (!HASH.test(infoHash)) throw new ApiError(400, 'validation', 'Invalid folder.');
  await apiRequest(`${BASE}/Orphans/${infoHash}`, { method: 'DELETE' });
}

export async function listBtUsers(signal?: AbortSignal): Promise<BtUserSummary[]> {
  const value = await apiRequest<unknown>(`${BASE}/Users`, init(signal));
  if (!isRecord(value) || !Array.isArray(value.Items)) throw invalidResponse('BT user list');
  return value.Items.map((item: unknown) => {
    if (!isRecord(item)
      || !validUuid(item.UserId)
      || !validText(item.Username, 256)
      || typeof item.IsAdmin !== 'boolean'
      || typeof item.Disabled !== 'boolean'
      || typeof item.Enabled !== 'boolean'
      || !isOptionalCount(item.QuotaOverride)
      || !isOptionalCount(item.MaxActiveOverride)
      || !isOptionalCount(item.EffectiveQuotaBytes)
      || !isOptionalCount(item.EffectiveMaxActive)
      || !isOptionalCount(item.TrafficQuotaOverride)
      || !isOptionalCount(item.EffectiveTrafficQuotaBytes)
      || !isCount(item.TrafficUsedBytes)
      || !isCount(item.UsedBytes)
      || !isCount(item.Active)
      || !isCount(item.Torrents)
      || !isCount(item.StreamBytes30Days)) {
      throw invalidResponse('BT user');
    }
    return {
      userId: item.UserId,
      username: item.Username,
      isAdmin: item.IsAdmin,
      disabled: item.Disabled,
      enabled: item.Enabled,
      quotaOverride: item.QuotaOverride,
      maxActiveOverride: item.MaxActiveOverride,
      effectiveQuotaBytes: item.EffectiveQuotaBytes,
      effectiveMaxActive: item.EffectiveMaxActive,
      trafficQuotaOverride: item.TrafficQuotaOverride,
      effectiveTrafficQuotaBytes: item.EffectiveTrafficQuotaBytes,
      trafficUsedBytes: item.TrafficUsedBytes,
      usedBytes: item.UsedBytes,
      active: item.Active,
      torrents: item.Torrents,
      streamBytes30Days: item.StreamBytes30Days,
    };
  });
}

export async function getBtUser(userId: string, signal?: AbortSignal): Promise<BtUserDetail> {
  return toUserDetail(await apiRequest<unknown>(`${BASE}/Users/${requireUuid(userId)}`, init(signal)));
}

export async function saveBtUser(
  userId: string,
  enabled: boolean,
  limits: BtUserLimits,
): Promise<BtUserDetail> {
  return toUserDetail(await apiRequest<unknown>(`${BASE}/Users/${requireUuid(userId)}`, {
    method: 'PUT',
    body: JSON.stringify({
      Enabled: enabled,
      QuotaBytes: limits.quotaBytes,
      MaxActive: limits.maxActive,
      TrafficQuotaBytes: limits.trafficQuotaBytes,
    }),
  }));
}

export async function getBtTraffic(days: number, signal?: AbortSignal): Promise<BtTraffic> {
  const bounded = Math.min(400, Math.max(1, Math.trunc(days)));
  return toTraffic(await apiRequest<unknown>(`${BASE}/Traffic?Days=${String(bounded)}`, init(signal)));
}

function toSettings(value: unknown): BtSpaceSettings {
  if (!isRecord(value)
    || !validUuid(value.ClientId)
    || !validText(value.RootPath, 1024)
    || typeof value.Revision !== 'number' || !Number.isSafeInteger(value.Revision) || value.Revision < 1
    || !isOptionalCount(value.DefaultQuotaBytes)
    || !isOptionalCount(value.DefaultMaxActive)
    || !isOptionalCount(value.DefaultDownloadLimit)
    || !isOptionalCount(value.DefaultUploadLimit)
    || !isOptionalCount(value.DefaultTrafficQuotaBytes)
    || !isCount(value.LiveIntervalSeconds)
    || !isCount(value.CleanupGraceDays)) {
    throw invalidResponse('BT settings');
  }
  return {
    clientId: value.ClientId,
    rootPath: value.RootPath,
    revision: value.Revision,
    defaults: {
      quotaBytes: value.DefaultQuotaBytes,
      maxActive: value.DefaultMaxActive,
      downloadLimit: value.DefaultDownloadLimit,
      uploadLimit: value.DefaultUploadLimit,
      trafficQuotaBytes: value.DefaultTrafficQuotaBytes,
    },
    policy: {
      liveIntervalSeconds: value.LiveIntervalSeconds,
      cleanupGraceDays: value.CleanupGraceDays,
    },
  };
}

function toTorrent(value: unknown): BtSpaceTorrent {
  if (!isRecord(value)
    || !validUuid(value.Id)
    || !validText(value.Name, 512)
    || typeof value.InfoHash !== 'string' || !HASH.test(value.InfoHash)
    || !btStates.includes(value.State as BtState)
    || !(value.Problem === null || validText(value.Problem, 64))
    || !(value.ClientState === null || validText(value.ClientState, 64))
    || typeof value.Progress !== 'number'
    || !isCount(value.TotalSize)
    || !isCount(value.DownloadRate)
    || !isCount(value.UploadRate)
    || !isCount(value.DownloadedBytes)
    || !isCount(value.UploadedBytes)
    || !(value.Ratio === null || (typeof value.Ratio === 'number' && value.Ratio >= 0))
    || typeof value.Paused !== 'boolean'
    || typeof value.QuotaPaused !== 'boolean'
    || typeof value.OverQuota !== 'boolean'
    || typeof value.Detached !== 'boolean'
    || typeof value.Sequential !== 'boolean'
    || !isOptionalCount(value.DownloadLimit)
    || !isOptionalCount(value.UploadLimit)
    || !validDate(value.CreatedAt)
    || !Array.isArray(value.Owners)) {
    throw invalidResponse('BT torrent');
  }
  return {
    id: value.Id,
    name: value.Name,
    infoHash: value.InfoHash,
    state: value.State as BtState,
    problem: value.Problem,
    clientState: value.ClientState,
    progress: value.Progress,
    totalSize: value.TotalSize,
    downloadRate: value.DownloadRate,
    uploadRate: value.UploadRate,
    downloadedBytes: value.DownloadedBytes,
    uploadedBytes: value.UploadedBytes,
    ratio: value.Ratio,
    paused: value.Paused,
    quotaPaused: value.QuotaPaused,
    overQuota: value.OverQuota,
    detached: value.Detached,
    sequential: value.Sequential,
    downloadLimit: value.DownloadLimit,
    uploadLimit: value.UploadLimit,
    createdAt: value.CreatedAt,
    owners: value.Owners.map((owner: unknown) => {
      if (!isRecord(owner) || !validUuid(owner.UserId) || !validText(owner.Username, 256)) {
        throw invalidResponse('BT torrent owner');
      }
      return { userId: owner.UserId, username: owner.Username };
    }),
  };
}

function toFile(value: unknown): BtSpaceFile {
  if (!isRecord(value)
    || !validUuid(value.Id)
    || !validText(value.Path, 2048)
    || !isCount(value.Size)
    || typeof value.MediaKind !== 'string'
    || !isCount(value.Completed)
    || !isCount(value.Available)) {
    throw invalidResponse('BT file');
  }
  return {
    id: value.Id,
    path: value.Path,
    size: value.Size,
    mediaKind: value.MediaKind,
    completed: value.Completed,
    available: value.Available,
  };
}

function toTraffic(value: unknown): BtTraffic {
  if (!isRecord(value) || !Array.isArray(value.Days) || !Array.isArray(value.Users)) throw invalidResponse('BT traffic');
  return {
    days: value.Days.map((day: unknown) => {
      if (!isRecord(day)
        || typeof day.Day !== 'string' || !/^\d{4}-\d{2}-\d{2}$/.test(day.Day)
        || !isCount(day.DownloadedBytes)
        || !isCount(day.UploadedBytes)
        || !isCount(day.StreamBytes)) {
        throw invalidResponse('BT traffic day');
      }
      return { day: day.Day, downloadedBytes: day.DownloadedBytes, uploadedBytes: day.UploadedBytes, streamBytes: day.StreamBytes };
    }),
    users: value.Users.map((user: unknown) => {
      if (!isRecord(user)
        || !validUuid(user.UserId)
        || !(user.Username === null || validText(user.Username, 256))
        || !isCount(user.StreamBytes)
        || !isCount(user.DownloadedBytes)
        || !isCount(user.UploadedBytes)) {
        throw invalidResponse('BT traffic user');
      }
      return {
        userId: user.UserId,
        username: user.Username,
        streamBytes: user.StreamBytes,
        downloadedBytes: user.DownloadedBytes,
        uploadedBytes: user.UploadedBytes,
      };
    }),
  };
}

function toUserDetail(value: unknown): BtUserDetail {
  if (!isRecord(value)
    || !validUuid(value.UserId)
    || typeof value.Enabled !== 'boolean'
    || !isOptionalCount(value.QuotaOverride)
    || !isOptionalCount(value.MaxActiveOverride)
    || !isOptionalCount(value.TrafficQuotaOverride)
    || !isCount(value.UsedBytes)
    || !isCount(value.Active)
    || !isCount(value.Torrents)
    || !isCount(value.TrafficUsedBytes)) {
    throw invalidResponse('BT user');
  }
  return {
    userId: value.UserId,
    enabled: value.Enabled,
    quotaOverride: value.QuotaOverride,
    maxActiveOverride: value.MaxActiveOverride,
    trafficQuotaOverride: value.TrafficQuotaOverride,
    usedBytes: value.UsedBytes,
    active: value.Active,
    torrents: value.Torrents,
    trafficUsedBytes: value.TrafficUsedBytes,
  };
}

function isCount(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}

function isOptionalCount(value: unknown): value is number | null {
  return value === null || isCount(value);
}

function requireUuid(value: string): string {
  if (!validUuid(value)) throw new ApiError(400, 'validation', 'Invalid identifier.');
  return value;
}
