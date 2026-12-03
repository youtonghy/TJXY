import { Alert, Button, Card, Chip, Label, ProgressBar, Radio, RadioGroup, TextArea, TextField } from '@heroui/react';
import { FolderOpen, Plus, RefreshCw, Trash2 } from 'lucide-react';
import { useEffect, useState } from 'react';
import { Link } from 'react-router-dom';
import { formatBytes } from '../../clientReleases/releaseFormat';
import { useTranslate } from '../../settings/i18n';
import { ConfirmDialog } from '../../ui/ConfirmDialog';
import {
  BtApiError,
  MAX_TORRENT_FILE_BYTES,
  addBtTorrent,
  getBtStatus,
  listBtTorrents,
  removeBtTorrent,
  type BtStatus,
  type BtTorrent,
  type BtTorrentState,
} from './btApi';
import { btErrorMessage, btProblemLabel, type Translate } from './btMessages';

const POLL_INTERVAL_MS = 5_000;
type SourceKind = 'magnet' | 'file';

const stateColors: Record<BtTorrentState, 'accent' | 'success' | 'danger' | 'warning' | 'default'> = {
  Downloading: 'accent',
  Completed: 'success',
  Failed: 'danger',
  Missing: 'warning',
  Removing: 'default',
};

export function BtPage() {
  const tr = useTranslate();
  const [status, setStatus] = useState<BtStatus>();
  const [torrents, setTorrents] = useState<BtTorrent[]>();
  const [loadError, setLoadError] = useState<unknown>();
  const [refreshKey, setRefreshKey] = useState(0);
  const load = () => { setRefreshKey((key) => key + 1); };

  useEffect(() => {
    let active = true;
    void getBtStatus()
      .then(async (nextStatus) => {
        const nextTorrents = nextStatus.enabled ? await listBtTorrents() : [];
        if (!active) return;
        setStatus(nextStatus);
        setTorrents(nextTorrents);
        setLoadError(undefined);
      })
      .catch((error: unknown) => { if (active) setLoadError(error); });
    return () => { active = false; };
  }, [refreshKey]);

  useEffect(() => {
    const timer = window.setInterval(() => { setRefreshKey((key) => key + 1); }, POLL_INTERVAL_MS);
    return () => { window.clearInterval(timer); };
  }, []);

  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-end justify-between gap-3">
        <div>
          <p className="text-sm font-medium text-accent">{tr('Your private downloads', '你的个人下载')}</p>
          <h1 className="mt-1 text-3xl font-semibold">{tr('BT downloads', 'BT 下载')}</h1>
          <p className="mt-1 text-muted">{tr('Torrents you add here are only visible to you and stay out of the media libraries. A torrent someone else already downloaded is shared instead of downloaded again.', '在这里添加的种子只有你能看到，也不会进入媒体库。别人已下载过的同一种子会直接共享，不会重复下载。')}</p>
        </div>
        <Button aria-label={tr('Reload', '刷新')} isIconOnly onPress={load} size="sm" variant="ghost">
          <RefreshCw aria-hidden="true" className="size-4" />
        </Button>
      </div>
      {loadError !== undefined && (
        <Alert role="alert" status="danger">
          <Alert.Content><Alert.Description>{btErrorMessage(loadError, tr)}</Alert.Description></Alert.Content>
        </Alert>
      )}
      {status === undefined ? null : !status.enabled ? (
        <Card><Card.Content className="py-8 text-center text-muted">{tr('BT downloads are not enabled for your account. Ask an administrator to turn them on.', '你的账户未开通 BT 下载，请联系管理员开通。')}</Card.Content></Card>
      ) : (
        <>
          {!status.configured && (
            <Alert status="warning">
              <Alert.Content><Alert.Description>{tr('An administrator has not set up BT downloads yet, so new torrents cannot be added.', '管理员尚未配置 BT 下载，暂时无法添加新种子。')}</Alert.Description></Alert.Content>
            </Alert>
          )}
          {status.configured && <AddTorrentCard onAdded={load} />}
          <TorrentList onChanged={load} torrents={torrents ?? []} />
        </>
      )}
    </div>
  );
}

function AddTorrentCard({ onAdded }: { onAdded: () => void }) {
  const tr = useTranslate();
  const [sourceKind, setSourceKind] = useState<SourceKind>('magnet');
  const [magnetUri, setMagnetUri] = useState('');
  const [torrentFile, setTorrentFile] = useState<File | null>(null);
  const [fileInputKey, setFileInputKey] = useState(0);
  const [pending, setPending] = useState(false);
  const [message, setMessage] = useState<{ tone: 'success' | 'danger'; text: string }>();
  const canSubmit = !pending && (sourceKind === 'magnet' ? magnetUri.trim().length > 0 : torrentFile !== null);

  const submit = async () => {
    setPending(true);
    setMessage(undefined);
    try {
      const result = await addBtTorrent(sourceKind === 'magnet' || torrentFile === null
        ? { magnetUri }
        : { torrentFile });
      setMessage({
        tone: 'success',
        text: result.duplicate
          ? tr('This torrent was already downloaded or downloading; it is now in your list.', '该种子已有人下载，已直接加入你的列表。')
          : tr('Download started.', '已开始下载。'),
      });
      setMagnetUri('');
      setTorrentFile(null);
      setFileInputKey((key) => key + 1);
      onAdded();
    } catch (error) {
      setMessage({ tone: 'danger', text: btErrorMessage(error, tr) });
    } finally {
      setPending(false);
    }
  };

  return (
    <Card>
      <Card.Header><Card.Title>{tr('Add a torrent', '添加种子')}</Card.Title></Card.Header>
      <Card.Content className="space-y-4">
        <RadioGroup onChange={(value) => { setSourceKind(value as SourceKind); }} orientation="horizontal" value={sourceKind}>
          <Label>{tr('Source', '来源')}</Label>
          <Radio value="magnet"><Radio.Control><Radio.Indicator /></Radio.Control><Radio.Content>{tr('Magnet link', '磁力链接')}</Radio.Content></Radio>
          <Radio value="file"><Radio.Control><Radio.Indicator /></Radio.Control><Radio.Content>{tr('Torrent file', '种子文件')}</Radio.Content></Radio>
        </RadioGroup>
        {sourceKind === 'magnet' ? (
          <TextField fullWidth>
            <Label>{tr('Magnet link', '磁力链接')}</Label>
            <TextArea className="min-h-20 font-mono text-xs" onChange={(event) => { setMagnetUri(event.currentTarget.value); }} placeholder="magnet:?xt=urn:btih:..." value={magnetUri} />
          </TextField>
        ) : (
          <label className="block space-y-2 text-sm">
            <span className="font-medium">{tr('Torrent file', '种子文件')}</span>
            <input
              accept=".torrent,application/x-bittorrent"
              aria-label={tr('Torrent file', '种子文件')}
              className="block w-full text-sm"
              key={fileInputKey}
              onChange={(event) => {
                const file = event.currentTarget.files?.[0] ?? null;
                if (file !== null && file.size > MAX_TORRENT_FILE_BYTES) {
                  setMessage({ tone: 'danger', text: tr('The torrent file is larger than 2 MiB.', '种子文件超过 2 MiB。') });
                  event.currentTarget.value = '';
                  setTorrentFile(null);
                  return;
                }
                setTorrentFile(file);
              }}
              type="file"
            />
          </label>
        )}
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

function TorrentList({ torrents, onChanged }: { torrents: BtTorrent[]; onChanged: () => void }) {
  const tr = useTranslate();
  if (torrents.length === 0) {
    return <Card><Card.Content className="py-8 text-center text-muted">{tr('You have no torrents yet.', '你还没有任何种子。')}</Card.Content></Card>;
  }
  return (
    <ul aria-label={tr('My torrents', '我的种子')} className="space-y-3">
      {torrents.map((torrent) => (
        <li key={torrent.id}>
          <Card>
            <Card.Content className="space-y-3">
              <div className="flex flex-wrap items-start justify-between gap-3">
                <div className="min-w-0 flex-1">
                  <p className="break-all font-medium">{torrent.name}</p>
                  <p className="mt-1 text-xs tabular-nums text-muted">
                    {`${String(Math.floor(torrent.progress * 1000) / 10)}%`}
                    {torrent.totalSize > 0 && ` · ${formatBytes(torrent.totalSize)}`}
                    {torrent.state === 'Downloading' && torrent.downloadRate > 0 && ` · ${formatBytes(torrent.downloadRate)}/s`}
                  </p>
                </div>
                <div className="flex items-center gap-2">
                  <Chip color={stateColors[torrent.state]} size="sm" variant="soft">{stateLabel(torrent.state, tr)}</Chip>
                  {torrent.state === 'Completed' && (
                    <Link className="inline-flex items-center gap-1 rounded-md px-2 py-1 text-sm font-medium text-accent hover:bg-default" to={`/app/bt/${torrent.id}`}>
                      <FolderOpen aria-hidden="true" className="size-4" />{tr('Open', '打开')}
                    </Link>
                  )}
                  <RemoveButton onRemoved={onChanged} torrent={torrent} />
                </div>
              </div>
              {torrent.state === 'Downloading' && (
                <ProgressBar aria-label={`${torrent.name} ${tr('progress', '进度')}`} size="sm" value={torrent.progress * 100}>
                  <ProgressBar.Track><ProgressBar.Fill /></ProgressBar.Track>
                </ProgressBar>
              )}
              {torrent.problem !== null && <p className="text-sm text-danger">{btProblemLabel(torrent.problem, tr)}</p>}
            </Card.Content>
          </Card>
        </li>
      ))}
    </ul>
  );
}

function RemoveButton({ torrent, onRemoved }: { torrent: BtTorrent; onRemoved: () => void }) {
  const tr = useTranslate();
  const [pending, setPending] = useState(false);
  return (
    <ConfirmDialog
      cancelLabel={tr('Cancel', '取消')}
      closeLabel={tr('Close', '关闭')}
      confirmLabel={tr('Remove', '移除')}
      description={tr('The torrent is removed from your list. Its files are deleted only when nobody else still has it.', '种子会从你的列表中移除。只有在没有其他人使用时，文件才会被删除。')}
      errorDescription={tr('The torrent could not be removed. Try again.', '无法移除该种子，请重试。')}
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
      title={tr('Remove this torrent?', '移除这个种子？')}
      trigger={(
        <Button aria-label={`${tr('Remove', '移除')} ${torrent.name}`} isIconOnly size="sm" variant="ghost">
          <Trash2 aria-hidden="true" className="size-4" />
        </Button>
      )}
    />
  );
}

function stateLabel(state: BtTorrentState, tr: Translate): string {
  switch (state) {
    case 'Downloading': return tr('Downloading', '下载中');
    case 'Completed': return tr('Ready to watch', '可观看');
    case 'Failed': return tr('Failed', '失败');
    case 'Missing': return tr('Removed from downloader', '已在下载器中移除');
    case 'Removing': return tr('Removing', '正在移除');
  }
}
