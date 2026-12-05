import { Alert, Button, Card, Chip, Label, ProgressBar, SearchField, Tabs, TextArea, TextField } from '@heroui/react';
import { FileUp, FolderOpen, Play, Plus, RotateCcw, Trash2 } from 'lucide-react';
import { useEffect, useMemo, useRef, useState, type DragEvent, type Key } from 'react';
import { Link } from 'react-router-dom';

import { formatBytes, formatDuration, formatPercent, formatRate } from '../../bt/btFormat';
import { etaSeconds, type BtLiveSnapshot } from '../../bt/btLive';
import { useTranslate } from '../../settings/i18n';
import { ConfirmDialog } from '../../ui/ConfirmDialog';
import {
  BtApiError,
  MAX_TORRENT_FILE_BYTES,
  addBtTorrent,
  listBtTorrents,
  removeBtTorrent,
  retryBtTorrent,
  withLive,
  type BtTorrent,
  type BtTorrentState,
} from './btApi';
import { useBtDrive } from './btDriveContext';
import { btErrorMessage, btProblemLabel, type Translate } from './btMessages';

/** Polling interval while live updates are unavailable. */
const POLL_MS = 5_000;
const filters = ['all', 'active', 'done', 'failed'] as const;
type Filter = typeof filters[number];

const stateColors: Record<BtTorrentState, 'accent' | 'success' | 'danger' | 'warning' | 'default'> = {
  Downloading: 'accent',
  Completed: 'success',
  Failed: 'danger',
  Missing: 'warning',
  Removing: 'default',
};

export function BtDownloadsPage() {
  const tr = useTranslate();
  const { status, live, reloadQuota } = useBtDrive();
  const [torrents, setTorrents] = useState<BtTorrent[]>();
  const [error, setError] = useState<unknown>();
  const [refreshKey, setRefreshKey] = useState(0);
  const [filter, setFilter] = useState<Filter>('all');
  const [search, setSearch] = useState('');
  const reload = () => { setRefreshKey((key) => key + 1); };

  useEffect(() => {
    let active = true;
    void listBtTorrents()
      .then((items) => { if (active) { setTorrents(items); setError(undefined); } })
      .catch((reason: unknown) => { if (active) setError(reason); });
    return () => { active = false; };
  }, [refreshKey]);

  useEffect(() => {
    if (live.connected) return undefined;
    const timer = window.setInterval(() => { setRefreshKey((key) => key + 1); }, POLL_MS);
    return () => { window.clearInterval(timer); };
  }, [live.connected]);

  // Reload the list when the live stream reports tasks the list does not know or new states.
  const liveById = useMemo(() => new Map(live.snapshot?.torrents.map((torrent) => [torrent.id, torrent])), [live.snapshot]);
  const stale = torrents !== undefined && live.snapshot !== null && (
    live.snapshot.torrents.some((item) => !torrents.some((torrent) => torrent.id === item.id))
    || torrents.some((torrent) => { const item = liveById.get(torrent.id); return item !== undefined && item.state !== torrent.state; })
  );
  const reloadedFor = useRef<BtLiveSnapshot | null>(null);
  useEffect(() => {
    if (!stale || live.snapshot === reloadedFor.current) return;
    reloadedFor.current = live.snapshot;
    setRefreshKey((key) => key + 1);
    reloadQuota();
  }, [stale, live.snapshot, reloadQuota]);

  const merged = useMemo(() => (torrents ?? []).map((torrent) => withLive(torrent, liveById.get(torrent.id))), [torrents, liveById]);
  const needle = search.trim().toLowerCase();
  const visible = merged.filter((torrent) => matches(torrent, filter) && (needle === '' || torrent.name.toLowerCase().includes(needle)));
  const counts = Object.fromEntries(filters.map((item) => [item, merged.filter((torrent) => matches(torrent, item)).length])) as Record<Filter, number>;
  const labels: Record<Filter, string> = {
    all: tr('All', '全部'),
    active: tr('Downloading', '下载中'),
    done: tr('Finished', '已完成'),
    failed: tr('Failed', '失败'),
  };

  return (
    <div className="space-y-6">
      {status.configured && <AddTorrentCard onAdded={() => { reload(); reloadQuota(); }} />}
      {error !== undefined && (
        <Alert role="alert" status="danger"><Alert.Content><Alert.Description>{btErrorMessage(error, tr)}</Alert.Description></Alert.Content></Alert>
      )}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <Tabs aria-label={tr('Filter downloads', '筛选下载')} onSelectionChange={(key: Key) => { setFilter(filters.find((item) => item === key) ?? 'all'); }} selectedKey={filter}>
          <Tabs.ListContainer>
            <Tabs.List>
              {filters.map((item) => (
                <Tabs.Tab className="gap-1.5 whitespace-nowrap px-3" id={item} key={item}>
                  {labels[item]}<span className="tabular-nums text-muted">{counts[item]}</span><Tabs.Indicator />
                </Tabs.Tab>
              ))}
            </Tabs.List>
          </Tabs.ListContainer>
        </Tabs>
        <SearchField aria-label={tr('Search downloads', '搜索下载')} className="w-full sm:w-64" onChange={setSearch} value={search}>
          <SearchField.Group>
            <SearchField.SearchIcon />
            <SearchField.Input placeholder={tr('Name', '名称')} />
            <SearchField.ClearButton />
          </SearchField.Group>
        </SearchField>
      </div>
      {torrents === undefined ? null : visible.length === 0 ? (
        <Card>
          <Card.Content className="py-10 text-center text-muted">
            {merged.length === 0 ? tr('No downloads yet. Add a magnet link or a torrent file above.', '还没有下载任务。在上方添加磁力链接或种子文件。') : tr('Nothing matches this filter.', '没有符合条件的任务。')}
          </Card.Content>
        </Card>
      ) : (
        <ul aria-label={tr('Download tasks', '下载任务')} className="space-y-3">
          {visible.map((torrent) => (
            <li key={torrent.id}>
              <TaskCard onChanged={() => { reload(); reloadQuota(); }} torrent={torrent} />
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

function matches(torrent: BtTorrent, filter: Filter): boolean {
  switch (filter) {
    case 'all': return true;
    case 'active': return torrent.state === 'Downloading';
    case 'done': return torrent.state === 'Completed';
    case 'failed': return torrent.state === 'Failed' || torrent.state === 'Missing';
  }
}

function TaskCard({ torrent, onChanged }: { torrent: BtTorrent; onChanged: () => void }) {
  const tr = useTranslate();
  const [retrying, setRetrying] = useState(false);
  const [message, setMessage] = useState<string>();
  const downloading = torrent.state === 'Downloading';
  const eta = downloading && !torrent.paused && !torrent.quotaPaused
    ? etaSeconds(torrent.totalSize, torrent.completedBytes, torrent.downloadRate)
    : null;
  const retry = async () => {
    setRetrying(true);
    setMessage(undefined);
    try {
      await retryBtTorrent(torrent.id);
      onChanged();
    } catch (error) {
      setMessage(btErrorMessage(error, tr));
    } finally {
      setRetrying(false);
    }
  };
  return (
    <Card>
      <Card.Content className="space-y-3">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="min-w-0 flex-1">
            <p className="break-all font-medium">{torrent.name}</p>
            <p className="mt-1 text-xs tabular-nums text-muted">
              {torrent.totalSize > 0 ? `${formatBytes(torrent.completedBytes)} / ${formatBytes(torrent.totalSize)}` : tr('Fetching details…', '正在获取信息…')}
              {downloading && ` · ${formatPercent(torrent.progress)}`}
              {downloading && ` · ↓ ${formatRate(torrent.downloadRate)}`}
              {torrent.uploadRate > 0 && ` · ↑ ${formatRate(torrent.uploadRate)}`}
              {eta !== null && ` · ${tr('about', '约')} ${formatDuration(eta)} ${tr('left', '剩余')}`}
            </p>
          </div>
          <div className="flex items-center gap-1">
            <Chip color={stateColors[torrent.state]} size="sm" variant="soft">{taskLabel(torrent, tr)}</Chip>
            {(torrent.state === 'Downloading' || torrent.state === 'Completed') && (
              <Link aria-label={`${tr('Play', '播放')} ${torrent.name}`} className="inline-flex size-8 items-center justify-center rounded-md text-muted hover:bg-default hover:text-foreground" to={`/app/bt/play/${torrent.id}`}>
                <Play aria-hidden="true" className="size-4" />
              </Link>
            )}
            <Link aria-label={`${tr('Show files', '查看文件')} ${torrent.name}`} className="inline-flex size-8 items-center justify-center rounded-md text-muted hover:bg-default hover:text-foreground" to="/app/bt/files">
              <FolderOpen aria-hidden="true" className="size-4" />
            </Link>
            {(torrent.state === 'Failed' || torrent.state === 'Missing') && (
              <Button aria-label={`${tr('Retry', '重试')} ${torrent.name}`} isIconOnly isPending={retrying} onPress={() => { void retry(); }} size="sm" variant="ghost">
                <RotateCcw aria-hidden="true" className="size-4" />
              </Button>
            )}
            <RemoveButton onRemoved={onChanged} torrent={torrent} />
          </div>
        </div>
        {downloading && (
          <ProgressBar aria-label={`${torrent.name} ${tr('progress', '进度')}`} color={torrent.paused || torrent.quotaPaused ? 'warning' : 'accent'} size="sm" value={torrent.progress * 100}>
            <ProgressBar.Track><ProgressBar.Fill /></ProgressBar.Track>
          </ProgressBar>
        )}
        {torrent.problem !== null && <p className="text-sm text-danger">{btProblemLabel(torrent.problem, tr)}</p>}
        {downloading && torrent.quotaPaused && (
          <p className="text-sm text-warning">{tr('Paused: this month\'s traffic is used up. It continues next month or when an administrator raises your quota.', '已暂停：本月流量已用完。下月或管理员调高配额后会继续。')}</p>
        )}
        {downloading && torrent.paused && (
          <p className="text-sm text-warning">
            {torrent.overQuota
              ? tr('Paused: this task does not fit in your storage quota. Remove other files or ask an administrator.', '已暂停：该任务超出你的空间配额。请删除其他文件，或联系管理员。')
              : tr('Paused by an administrator.', '已被管理员暂停。')}
          </p>
        )}
        {message !== undefined && <p className="text-sm text-danger" role="alert">{message}</p>}
      </Card.Content>
    </Card>
  );
}

function taskLabel(torrent: BtTorrent, tr: Translate): string {
  if (torrent.state === 'Downloading' && (torrent.paused || torrent.quotaPaused)) return tr('Paused', '已暂停');
  switch (torrent.state) {
    case 'Downloading': return tr('Downloading', '下载中');
    case 'Completed': return tr('Finished', '已完成');
    case 'Failed': return tr('Failed', '失败');
    case 'Missing': return tr('Removed from downloader', '已在下载器中移除');
    case 'Removing': return tr('Removing', '正在移除');
  }
}

function RemoveButton({ torrent, onRemoved }: { torrent: BtTorrent; onRemoved: () => void }) {
  const tr = useTranslate();
  const [pending, setPending] = useState(false);
  return (
    <ConfirmDialog
      cancelLabel={tr('Cancel', '取消')}
      closeLabel={tr('Close', '关闭')}
      confirmLabel={tr('Remove', '移除')}
      description={tr('The task and its files leave your drive. The downloaded data is kept for a while in case you or someone else adds it again, then it is cleaned up.', '任务及其文件会从你的网盘中移除。已下载的数据会保留一段时间，方便你或他人再次添加，之后才会被清理。')}
      errorDescription={tr('The task could not be removed. Try again.', '无法移除该任务，请重试。')}
      errorTitle={tr('Remove failed', '移除失败')}
      isPending={pending}
      onConfirm={async () => {
        setPending(true);
        try {
          await removeBtTorrent(torrent.id);
          onRemoved();
        } catch (error) {
          if (!(error instanceof BtApiError && error.status === 404)) throw error;
          onRemoved();
        } finally {
          setPending(false);
        }
      }}
      title={tr('Remove this task?', '移除这个任务？')}
      trigger={(
        <Button aria-label={`${tr('Remove', '移除')} ${torrent.name}`} isIconOnly size="sm" variant="ghost">
          <Trash2 aria-hidden="true" className="size-4" />
        </Button>
      )}
    />
  );
}

function AddTorrentCard({ onAdded }: { onAdded: () => void }) {
  const tr = useTranslate();
  const [magnetUri, setMagnetUri] = useState('');
  const [torrentFile, setTorrentFile] = useState<File | null>(null);
  const [dragging, setDragging] = useState(false);
  const [pending, setPending] = useState(false);
  const [message, setMessage] = useState<{ tone: 'success' | 'danger'; text: string }>();
  const fileInput = useRef<HTMLInputElement>(null);
  const canSubmit = !pending && (magnetUri.trim().length > 0 || torrentFile !== null);

  const pick = (file: File | null) => {
    if (file !== null && file.size > MAX_TORRENT_FILE_BYTES) {
      setMessage({ tone: 'danger', text: tr('The torrent file is larger than 2 MiB.', '种子文件超过 2 MiB。') });
      setTorrentFile(null);
      return;
    }
    setMessage(undefined);
    setTorrentFile(file);
  };

  const onDrop = (event: DragEvent<HTMLDivElement>) => {
    event.preventDefault();
    setDragging(false);
    const file = event.dataTransfer.files[0];
    if (file !== undefined) { pick(file); return; }
    const text = event.dataTransfer.getData('text/plain').trim();
    if (text.toLowerCase().startsWith('magnet:?')) setMagnetUri(text);
  };

  const submit = async () => {
    setPending(true);
    setMessage(undefined);
    try {
      const result = await addBtTorrent(torrentFile !== null ? { torrentFile } : { magnetUri });
      setMessage({
        tone: 'success',
        text: result.duplicate
          ? tr('Someone already has this torrent; it is now in your drive without downloading it again.', '已有人下载过该种子，已直接加入你的网盘，无需重复下载。')
          : tr('Download started.', '已开始下载。'),
      });
      setMagnetUri('');
      setTorrentFile(null);
      if (fileInput.current !== null) fileInput.current.value = '';
      onAdded();
    } catch (error) {
      setMessage({ tone: 'danger', text: btErrorMessage(error, tr) });
    } finally {
      setPending(false);
    }
  };

  return (
    <Card>
      <Card.Header><Card.Title>{tr('New download', '新建下载')}</Card.Title></Card.Header>
      <Card.Content className="space-y-4">
        <div
          className={`grid gap-4 rounded-xl border border-dashed p-4 transition-colors md:grid-cols-[1fr_auto] ${dragging ? 'border-accent bg-accent/5' : 'border-separator'}`}
          data-testid="torrent-drop-zone"
          onDragLeave={() => { setDragging(false); }}
          onDragOver={(event) => { event.preventDefault(); setDragging(true); }}
          onDrop={onDrop}
        >
          <TextField fullWidth isDisabled={torrentFile !== null}>
            <Label>{tr('Magnet link', '磁力链接')}</Label>
            <TextArea className="min-h-20 font-mono text-xs" onChange={(event) => { setMagnetUri(event.currentTarget.value); }} placeholder="magnet:?xt=urn:btih:..." value={magnetUri} />
          </TextField>
          <div className="flex flex-col items-center justify-center gap-2 text-center text-sm text-muted md:w-56">
            <FileUp aria-hidden="true" className="size-6" />
            {torrentFile === null
              ? <span>{tr('Drop a .torrent file here, or', '把 .torrent 文件拖到这里，或')}</span>
              : <span className="break-all text-foreground">{torrentFile.name}</span>}
            <div className="flex gap-2">
              <Button onPress={() => { fileInput.current?.click(); }} size="sm" variant="secondary">{tr('Choose file', '选择文件')}</Button>
              {torrentFile !== null && (
                <Button onPress={() => { pick(null); if (fileInput.current !== null) fileInput.current.value = ''; }} size="sm" variant="ghost">{tr('Clear', '清除')}</Button>
              )}
            </div>
            <input
              accept=".torrent,application/x-bittorrent"
              aria-label={tr('Torrent file', '种子文件')}
              className="sr-only"
              onChange={(event) => { pick(event.currentTarget.files?.[0] ?? null); }}
              ref={fileInput}
              tabIndex={-1}
              type="file"
            />
          </div>
        </div>
        {message !== undefined && (
          <Alert status={message.tone}><Alert.Content><Alert.Description>{message.text}</Alert.Description></Alert.Content></Alert>
        )}
        <Button isDisabled={!canSubmit} isPending={pending} onPress={() => { void submit(); }}>
          <Plus aria-hidden="true" className="size-4" />{tr('Start download', '开始下载')}
        </Button>
      </Card.Content>
    </Card>
  );
}
