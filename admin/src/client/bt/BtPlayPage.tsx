import { Alert, Button, Card, Chip, ProgressBar } from '@heroui/react';
import { ArrowLeft, File, Music, Play, Video } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Link, useParams, useSearchParams } from 'react-router-dom';
import { formatBytes } from '../../bt/btFormat';
import { useTranslate } from '../../settings/i18n';
import { getApiBaseUrl, isDesktopShell } from '../api/apiBase';
import { DesktopPlayerSurface } from '../playback/DesktopPlayerSurface';
import { WebPlayerSurface } from '../playback/WebPlayerSurface';
import {
  getBtTorrentFiles,
  issueBtStream,
  saveBtPosition,
  type BtFile,
  type BtPosition,
  type BtTorrent,
} from './btApi';
import { btErrorMessage, type Translate } from './btMessages';

const POLL_INTERVAL_MS = 5_000;
/** How often the playback position is saved while it changes. */
export const POSITION_REPORT_MS = 10_000;
const TICKS_PER_SECOND = 10_000_000;

interface NowPlaying {
  file: BtFile;
  url: string;
  startPositionTicks: number;
}

/** Plays the files of one torrent; `?file=` starts that file right away. */
export function BtPlayPage() {
  const tr = useTranslate();
  const { torrentId: id = '' } = useParams();
  const [searchParams] = useSearchParams();
  const requestedFile = searchParams.get('file');
  const autoStarted = useRef(false);
  const [torrent, setTorrent] = useState<BtTorrent>();
  const [files, setFiles] = useState<BtFile[]>([]);
  const [error, setError] = useState<unknown>();
  const [nowPlaying, setNowPlaying] = useState<NowPlaying>();
  const [playError, setPlayError] = useState<string>();
  const [notice, setNotice] = useState<string>();
  const [startingId, setStartingId] = useState<string>();
  const [refreshKey, setRefreshKey] = useState(0);
  const downloading = torrent?.state === 'Downloading';

  const play = useCallback(async (file: BtFile) => {
    setStartingId(file.id);
    setPlayError(undefined);
    setNotice(undefined);
    try {
      const stream = await issueBtStream(file.id);
      const resume = file.position !== null && !file.position.played ? file.position.positionTicks : 0;
      setNowPlaying({ file, url: stream.url, startPositionTicks: resume });
      if (stream.sequentialDownload === false) {
        setNotice(tr('The downloader cannot fetch this file in order, so playback may stop until more of it arrives.', '下载器不支持按顺序下载，播放可能会停下来等待后续内容。'));
      }
    } catch (reason) {
      setPlayError(btErrorMessage(reason, tr));
    } finally {
      setStartingId(undefined);
    }
  }, [tr]);

  useEffect(() => {
    let active = true;
    void getBtTorrentFiles(id)
      .then((result) => {
        if (!active) return;
        setTorrent(result.torrent);
        setFiles(result.files);
        setError(undefined);
        // A file chosen in the drive starts once, as soon as it is known.
        const requested = autoStarted.current ? undefined : result.files.find((file) => file.id === requestedFile);
        if (requested?.playable === true) {
          autoStarted.current = true;
          void play(requested);
        }
      })
      .catch((reason: unknown) => { if (active) setError(reason); });
    return () => { active = false; };
  }, [id, refreshKey, requestedFile, play]);

  useEffect(() => {
    if (!downloading) return undefined;
    const timer = window.setInterval(() => { setRefreshKey((key) => key + 1); }, POLL_INTERVAL_MS);
    return () => { window.clearInterval(timer); };
  }, [downloading]);

  const onPositionSaved = useCallback((fileId: string, position: BtPosition) => {
    setFiles((current) => current.map((file) => (file.id === fileId ? { ...file, position } : file)));
  }, []);

  return (
    <div className="space-y-6">
      <Link className="inline-flex items-center gap-1 text-sm text-muted hover:text-foreground" to="/app/bt/files">
        <ArrowLeft aria-hidden="true" className="size-4" />{tr('Back to files', '返回文件')}
      </Link>
      {error !== undefined && (
        <Alert role="alert" status="danger"><Alert.Content><Alert.Description>{btErrorMessage(error, tr)}</Alert.Description></Alert.Content></Alert>
      )}
      {torrent !== undefined && (
        <>
          <div>
            <h1 className="break-all text-2xl font-semibold">{torrent.name}</h1>
            <p className="mt-1 text-sm text-muted">
              {tr(`${String(files.length)} files`, `${String(files.length)} 个文件`)}
              {torrent.totalSize > 0 && ` · ${formatBytes(torrent.totalSize)}`}
            </p>
          </div>
          {downloading && (
            <Card>
              <Card.Content className="space-y-2">
                <ProgressBar aria-label={tr('Download progress', '下载进度')} size="sm" value={torrent.progress * 100}>
                  <ProgressBar.Track><ProgressBar.Fill /></ProgressBar.Track>
                </ProgressBar>
                <p className="text-sm text-muted">
                  {torrent.paused
                    ? tr('Paused. Only the parts already downloaded can be played.', '已暂停，只能播放已下载的部分。')
                    : tr('Still downloading. You can start watching now; the downloader fetches the file you play from its beginning first.', '仍在下载。现在就可以开始观看，下载器会优先从头按顺序下载正在播放的文件。')}
                </p>
              </Card.Content>
            </Card>
          )}
          {nowPlaying !== undefined && (
            <BtPlayer
              key={nowPlaying.url}
              nowPlaying={nowPlaying}
              onError={() => { setPlayError(tr('This file could not be played here. Browsers cannot play every format; try the desktop app. A file that is still downloading may need more of its data first.', '无法在此播放该文件。浏览器不支持所有格式，可尝试桌面客户端；仍在下载的文件可能需要先下载更多内容。')); }}
              onPositionSaved={onPositionSaved}
            />
          )}
          {notice !== undefined && (
            <Alert status="warning"><Alert.Content><Alert.Description>{notice}</Alert.Description></Alert.Content></Alert>
          )}
          {playError !== undefined && (
            <Alert role="alert" status="warning"><Alert.Content><Alert.Description>{playError}</Alert.Description></Alert.Content></Alert>
          )}
          {torrent.state !== 'Completed' && !downloading ? (
            <Card><Card.Content className="py-8 text-center text-muted">{tr('These files cannot be played right now.', '这些文件暂时无法播放。')}</Card.Content></Card>
          ) : files.length === 0 ? (
            <Card><Card.Content className="py-8 text-center text-muted">{tr('The files appear here once the downloader knows them.', '下载器获取到文件列表后会显示在这里。')}</Card.Content></Card>
          ) : (
            <Card>
              <Card.Content className="p-0">
                <ul aria-label={tr('Files', '文件')} className="divide-y divide-separator">
                  {files.map((file) => (
                    <li className="flex items-center gap-3 px-4 py-3" key={file.id}>
                      <FileIcon file={file} />
                      <div className="min-w-0 flex-1">
                        <p className="break-all text-sm">{file.path}</p>
                        <p className="text-xs tabular-nums text-muted">
                          {formatBytes(file.size)}
                          {file.completed < file.size && ` · ${tr('downloaded', '已下载')} ${percent(file.size === 0 ? 1 : file.completed / file.size)}`}
                          {positionLabel(file.position, tr)}
                        </p>
                      </div>
                      {nowPlaying?.file.id === file.id && <Chip color="accent" size="sm" variant="soft">{tr('Playing', '播放中')}</Chip>}
                      {file.mediaKind !== 'Other' && (
                        <Button
                          aria-label={`${tr('Play', '播放')} ${file.path}`}
                          isDisabled={!file.playable}
                          isPending={startingId === file.id}
                          onPress={() => { void play(file); }}
                          size="sm"
                          variant="secondary"
                        >
                          <Play aria-hidden="true" className="size-4" />
                          {canResume(file.position) ? tr('Resume', '继续播放') : tr('Play', '播放')}
                        </Button>
                      )}
                    </li>
                  ))}
                </ul>
              </Card.Content>
            </Card>
          )}
        </>
      )}
    </div>
  );
}

function canResume(position: BtPosition | null): boolean {
  return position !== null && !position.played && position.positionTicks > 0;
}

function percent(fraction: number): string {
  return `${String(Math.floor(Math.min(1, Math.max(0, fraction)) * 100))}%`;
}

function positionLabel(position: BtPosition | null, tr: Translate): string {
  if (position === null) return '';
  if (position.played) return ` · ${tr('Watched', '已看完')}`;
  if (position.durationTicks === null || position.durationTicks <= 0 || position.positionTicks <= 0) return '';
  return ` · ${tr('Watched to', '看到')} ${percent(position.positionTicks / position.durationTicks)}`;
}

function FileIcon({ file }: { file: BtFile }) {
  const className = 'size-5 shrink-0 text-muted';
  if (file.mediaKind === 'Video') return <Video aria-hidden="true" className={className} />;
  if (file.mediaKind === 'Audio') return <Music aria-hidden="true" className={className} />;
  return <File aria-hidden="true" className={className} />;
}

/**
 * Saves the latest playback position every {@link POSITION_REPORT_MS} while it changes, when
 * playback pauses or ends, and when the player goes away.
 */
function usePositionReporter(fileId: string, onSaved: (fileId: string, position: BtPosition) => void) {
  const latest = useRef<{ positionTicks: number; durationTicks: number | null } | null>(null);
  const sent = useRef<number | null>(null);
  const onSavedRef = useRef(onSaved);
  useEffect(() => { onSavedRef.current = onSaved; }, [onSaved]);

  const flush = useCallback((keepalive = false) => {
    const current = latest.current;
    if (current === null || sent.current === current.positionTicks) return;
    sent.current = current.positionTicks;
    void saveBtPosition(fileId, current.positionTicks, current.durationTicks, keepalive ? { keepalive: true } : {})
      .then((position) => { if (!keepalive) onSavedRef.current(fileId, position); })
      .catch(() => { sent.current = null; });
  }, [fileId]);

  const update = useCallback((positionTicks: number, durationTicks: number | null) => {
    if (!Number.isFinite(positionTicks) || positionTicks < 0) return;
    latest.current = {
      positionTicks: Math.round(positionTicks),
      durationTicks: durationTicks !== null && Number.isFinite(durationTicks) && durationTicks > 0 ? Math.round(durationTicks) : null,
    };
  }, []);

  useEffect(() => {
    const timer = window.setInterval(() => { flush(); }, POSITION_REPORT_MS);
    return () => {
      window.clearInterval(timer);
      flush(true);
    };
  }, [flush]);

  return { update, flush };
}

function BtPlayer({ nowPlaying, onError, onPositionSaved }: {
  nowPlaying: NowPlaying;
  onError: () => void;
  onPositionSaved: (fileId: string, position: BtPosition) => void;
}) {
  const videoRef = useRef<HTMLVideoElement>(null);
  const desktop = isDesktopShell();
  const reporter = usePositionReporter(nowPlaying.file.id, onPositionSaved);
  const request = useMemo(() => ({
    loadId: nowPlaying.file.id,
    url: nowPlaying.url,
    serverOrigin: getApiBaseUrl(),
    startPositionTicks: nowPlaying.startPositionTicks,
    autoplay: true,
  }), [nowPlaying]);
  const noop = () => undefined;
  const fromVideo = () => {
    const video = videoRef.current;
    if (video === null) return;
    reporter.update(video.currentTime * TICKS_PER_SECOND, Number.isFinite(video.duration) ? video.duration * TICKS_PER_SECOND : null);
  };
  return (
    <div className="overflow-hidden rounded-lg bg-black shadow-sm">
      {desktop ? (
        <DesktopPlayerSurface
          onEnded={(positionTicks) => { reporter.update(positionTicks, positionTicks); reporter.flush(); }}
          onError={onError}
          onPhase={(snapshot) => {
            reporter.update(snapshot.positionTicks, snapshot.durationTicks ?? null);
            if (snapshot.phase === 'paused') reporter.flush();
          }}
          request={request}
          title={nowPlaying.file.path}
        />
      ) : (
        <WebPlayerSurface
          onCanPlay={noop}
          onEnded={() => { fromVideo(); reporter.flush(); }}
          onError={onError}
          onLoadedMetadata={() => {
            const video = videoRef.current;
            if (video !== null && nowPlaying.startPositionTicks > 0) video.currentTime = nowPlaying.startPositionTicks / TICKS_PER_SECOND;
          }}
          onPause={() => { fromVideo(); reporter.flush(); }}
          onPlay={noop}
          onTimeUpdate={fromVideo}
          src={nowPlaying.url}
          subtitles={null}
          title={nowPlaying.file.path}
          videoRef={videoRef}
        />
      )}
    </div>
  );
}
