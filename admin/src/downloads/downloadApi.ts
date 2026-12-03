import { ApiError, apiRequest } from '../api/httpClient';
import { invalidResponse, isRecord, validDate, validText, validUuid } from '../api/responseValidation';

const CLIENTS = '/Admin/Downloads/Clients';
const TASKS = '/Admin/Downloads/Tasks';
/** Matches the server limit for uploaded `.torrent` files. */
export const MAX_TORRENT_FILE_BYTES = 2 * 1024 * 1024;

export const downloadClientKinds = ['Transmission', 'QBittorrent'] as const;
export type DownloadClientKind = typeof downloadClientKinds[number];
export const downloadTaskStates = ['Downloading', 'Completed', 'Failed', 'Missing'] as const;
export type DownloadTaskState = typeof downloadTaskStates[number];

export interface DownloadClient {
  id: string;
  name: string;
  kind: DownloadClientKind;
  baseUrl: string;
  username: string;
  clientPathPrefix: string | null;
  serverPathPrefix: string | null;
  enabled: boolean;
  revision: number;
}

export interface DownloadClientList {
  items: DownloadClient[];
  encryptionAvailable: boolean;
}

export interface DownloadClientDraft {
  name: string;
  kind: DownloadClientKind;
  baseUrl: string;
  username: string;
  /** Empty keeps the saved password when editing. */
  password: string;
  clientPathPrefix: string;
  serverPathPrefix: string;
  enabled: boolean;
}

export interface DownloadTask {
  id: string;
  clientId: string;
  libraryId: string;
  storageRootId: string;
  relativePath: string;
  infoHash: string;
  name: string;
  state: DownloadTaskState;
  problem: string | null;
  clientState: string | null;
  progress: number;
  downloadRate: number;
  totalSize: number;
  scanJobId: string | null;
  createdAt: string;
  completedAt: string | null;
}

export interface AddDownloadTaskInput {
  clientId: string;
  libraryId: string;
  storageRootId: string;
  relativePath: string;
  source: { magnetUri: string } | { torrentFile: File };
}

export async function listDownloadClients(signal?: AbortSignal): Promise<DownloadClientList> {
  const value = await apiRequest<unknown>(CLIENTS, signal === undefined ? {} : { signal });
  if (!isRecord(value) || !Array.isArray(value.Items) || typeof value.EncryptionAvailable !== 'boolean') {
    throw invalidResponse('download client list');
  }
  return { items: value.Items.map(toClient), encryptionAvailable: value.EncryptionAvailable };
}

export async function createDownloadClient(draft: DownloadClientDraft): Promise<DownloadClient> {
  return toClient(await apiRequest<unknown>(CLIENTS, {
    method: 'POST',
    body: JSON.stringify(clientBody(draft, null)),
  }));
}

export async function updateDownloadClient(id: string, draft: DownloadClientDraft, revision: number): Promise<DownloadClient> {
  return toClient(await apiRequest<unknown>(`${CLIENTS}/${requireId(id)}`, {
    method: 'PUT',
    body: JSON.stringify(clientBody(draft, revision)),
  }));
}

export async function deleteDownloadClient(id: string, revision: number): Promise<void> {
  await apiRequest(`${CLIENTS}/${requireId(id)}`, {
    method: 'DELETE',
    body: JSON.stringify({ Revision: revision }),
  });
}

/** Tests unsaved settings; with `id` and no password the server reuses the saved password. */
export async function testDownloadClient(draft: DownloadClientDraft, id: string | null): Promise<void> {
  const value = await apiRequest<unknown>(`${CLIENTS}/Test`, {
    method: 'POST',
    body: JSON.stringify({
      ...(id === null ? {} : { Id: requireId(id) }),
      Kind: draft.kind,
      BaseUrl: requireText(draft.baseUrl, 'A client address is required.'),
      Username: draft.username.trim(),
      ...(draft.password.length > 0 ? { Password: draft.password } : {}),
    }),
  });
  if (!isRecord(value) || value.Status !== 'Success') throw invalidResponse('download client test result');
}

export async function listDownloadTasks(signal?: AbortSignal): Promise<DownloadTask[]> {
  const value = await apiRequest<unknown>(TASKS, signal === undefined ? {} : { signal });
  if (!isRecord(value) || !Array.isArray(value.Items)) throw invalidResponse('download task list');
  return value.Items.map(toTask);
}

export async function addDownloadTask(input: AddDownloadTaskInput): Promise<{ task: DownloadTask; duplicate: boolean }> {
  const source = 'magnetUri' in input.source
    ? { MagnetUri: requireText(input.source.magnetUri, 'A magnet link is required.') }
    : { TorrentFile: await encodeTorrentFile(input.source.torrentFile) };
  const value = await apiRequest<unknown>(TASKS, {
    method: 'POST',
    body: JSON.stringify({
      ClientId: requireId(input.clientId),
      LibraryId: requireId(input.libraryId),
      StorageRootId: requireId(input.storageRootId),
      RelativePath: input.relativePath.trim(),
      ...source,
    }),
  });
  if (!isRecord(value) || typeof value.Duplicate !== 'boolean') throw invalidResponse('download task');
  return { task: toTask(value.Task), duplicate: value.Duplicate };
}

export async function deleteDownloadTask(id: string, removeFromClient: boolean): Promise<void> {
  await apiRequest(`${TASKS}/${requireId(id)}`, {
    method: 'DELETE',
    body: JSON.stringify({ RemoveFromClient: removeFromClient }),
  });
}

async function encodeTorrentFile(file: File): Promise<string> {
  if (file.size === 0 || file.size > MAX_TORRENT_FILE_BYTES) {
    throw new ApiError(400, 'validation', 'The torrent file is empty or too large.');
  }
  const bytes = new Uint8Array(await file.arrayBuffer());
  let binary = '';
  const chunk = 0x8000;
  for (let offset = 0; offset < bytes.length; offset += chunk) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + chunk));
  }
  return btoa(binary);
}

function clientBody(draft: DownloadClientDraft, revision: number | null): Record<string, unknown> {
  const clientPrefix = draft.clientPathPrefix.trim();
  const serverPrefix = draft.serverPathPrefix.trim();
  if ((clientPrefix.length === 0) !== (serverPrefix.length === 0)) {
    throw new ApiError(400, 'validation', 'Both path mapping prefixes are required together.');
  }
  return {
    Name: requireText(draft.name, 'A client name is required.'),
    Kind: draft.kind,
    BaseUrl: requireText(draft.baseUrl, 'A client address is required.'),
    Username: draft.username.trim(),
    ...(draft.password.length > 0 ? { Password: draft.password } : {}),
    ClientPathPrefix: clientPrefix.length > 0 ? clientPrefix : null,
    ServerPathPrefix: serverPrefix.length > 0 ? serverPrefix : null,
    Enabled: draft.enabled,
    ...(revision === null ? {} : { Revision: revision }),
  };
}

function toClient(value: unknown): DownloadClient {
  if (!isRecord(value)
    || !validUuid(value.Id)
    || !validText(value.Name, 128)
    || !isKind(value.Kind)
    || !validText(value.BaseUrl, 2048)
    || !validText(value.Username, 256, true)
    || !optionalText(value.ClientPathPrefix)
    || !optionalText(value.ServerPathPrefix)
    || typeof value.Enabled !== 'boolean'
    || !isPositiveInteger(value.Revision)) {
    throw invalidResponse('download client');
  }
  return {
    id: value.Id,
    name: value.Name,
    kind: value.Kind,
    baseUrl: value.BaseUrl,
    username: value.Username,
    clientPathPrefix: value.ClientPathPrefix,
    serverPathPrefix: value.ServerPathPrefix,
    enabled: value.Enabled,
    revision: value.Revision,
  };
}

function toTask(value: unknown): DownloadTask {
  if (!isRecord(value)
    || !validUuid(value.Id)
    || !validUuid(value.ClientId)
    || !validUuid(value.LibraryId)
    || !validUuid(value.StorageRootId)
    || !validText(value.RelativePath, 1024, true)
    || typeof value.InfoHash !== 'string' || !/^[0-9a-f]{40}$/u.test(value.InfoHash)
    || !validText(value.Name, 512)
    || !isState(value.State)
    || !(value.Problem === null || validText(value.Problem, 64))
    || !(value.ClientState === null || validText(value.ClientState, 64))
    || typeof value.Progress !== 'number' || value.Progress < 0 || value.Progress > 1
    || !isNonNegativeNumber(value.DownloadRate)
    || !isNonNegativeNumber(value.TotalSize)
    || !(value.ScanJobId === null || validUuid(value.ScanJobId))
    || !validDate(value.CreatedAt)
    || !(value.CompletedAt === null || validDate(value.CompletedAt))) {
    throw invalidResponse('download task');
  }
  return {
    id: value.Id,
    clientId: value.ClientId,
    libraryId: value.LibraryId,
    storageRootId: value.StorageRootId,
    relativePath: value.RelativePath,
    infoHash: value.InfoHash,
    name: value.Name,
    state: value.State,
    problem: value.Problem,
    clientState: value.ClientState,
    progress: value.Progress,
    downloadRate: value.DownloadRate,
    totalSize: value.TotalSize,
    scanJobId: value.ScanJobId,
    createdAt: value.CreatedAt,
    completedAt: value.CompletedAt,
  };
}

function isKind(value: unknown): value is DownloadClientKind {
  return typeof value === 'string' && (downloadClientKinds as readonly string[]).includes(value);
}

function isState(value: unknown): value is DownloadTaskState {
  return typeof value === 'string' && (downloadTaskStates as readonly string[]).includes(value);
}

function optionalText(value: unknown): value is string | null {
  return value === null || validText(value, 1024);
}

function isPositiveInteger(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value > 0;
}

function isNonNegativeNumber(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}

function requireId(value: string): string {
  if (!validUuid(value)) throw new ApiError(400, 'validation', 'A valid identifier is required.');
  return value;
}

function requireText(value: string, message: string): string {
  const trimmed = value.trim();
  if (trimmed.length === 0) throw new ApiError(400, 'validation', message);
  return trimmed;
}
