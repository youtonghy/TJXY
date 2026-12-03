import { Alert, Button, Card, Chip } from '@heroui/react';
import { ArrowLeft, File, Music, Play, Video } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { Link, useParams } from 'react-router-dom';
import { formatBytes } from '../../clientReleases/releaseFormat';
import { useTranslate } from '../../settings/i18n';
import { getApiBaseUrl, isDesktopShell } from '../api/apiBase';
import { DesktopPlayerSurface } from '../playback/DesktopPlayerSurface';
import { WebPlayerSurface } from '../playback/WebPlayerSurface';
import { getBtTorrentFiles, issueBtStreamUrl, type BtFile, type BtTorrent } from './btApi';
import { btErrorMessage } from './btMessages';

interface NowPlaying {
  file: BtFile;
  url: string;
}

export function BtTorrentPage() {
  const tr = useTranslate();
  const { id = '' } = useParams();
  const [torrent, setTorrent] = useState<BtTorrent>();
  const [files, setFiles] = useState<BtFile[]>([]);
  const [error, setError] = useState<unknown>();
  const [nowPlaying, setNowPlaying] = useState<NowPlaying>();
  const [playError, setPlayError] = useState<string>();
  const [startingId, setStartingId] = useState<string>();

  useEffect(() => {
    let active = true;
    void getBtTorrentFiles(id)
      .then((result) => {
        if (!active) return;
        setTorrent(result.torrent);
        setFiles(result.files);
        setError(undefined);
      })
      .catch((reason: unknown) => { if (active) setError(reason); });
    return () => { active = false; };
  }, [id]);

  const play = async (file: BtFile) => {
    setStartingId(file.id);
    setPlayError(undefined);
    try {
      setNowPlaying({ file, url: await issueBtStreamUrl(file.id) });
    } catch (reason) {
      setPlayError(btErrorMessage(reason, tr));
    } finally {
      setStartingId(undefined);
    }
  };

  return (
    <div className="space-y-6">
      <Link className="inline-flex items-center gap-1 text-sm text-muted hover:text-foreground" to="/app/bt">
        <ArrowLeft aria-hidden="true" className="size-4" />{tr('Back to BT downloads', '返回 BT 下载')}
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
          {nowPlaying !== undefined && (
            <BtPlayer
              key={nowPlaying.url}
              nowPlaying={nowPlaying}
              onError={() => { setPlayError(tr('This file could not be played here. Browsers cannot play every format; try the desktop app.', '无法在此播放该文件。浏览器不支持所有格式，可尝试桌面客户端。')); }}
            />
          )}
          {playError !== undefined && (
            <Alert role="alert" status="warning"><Alert.Content><Alert.Description>{playError}</Alert.Description></Alert.Content></Alert>
          )}
          {torrent.state !== 'Completed' ? (
            <Card><Card.Content className="py-8 text-center text-muted">{tr('Files can be watched after the download finishes.', '下载完成后才能观看文件。')}</Card.Content></Card>
          ) : (
            <Card>
              <Card.Content className="p-0">
                <ul aria-label={tr('Files', '文件')} className="divide-y divide-separator">
                  {files.map((file) => (
                    <li className="flex items-center gap-3 px-4 py-3" key={file.id}>
                      <FileIcon file={file} />
                      <div className="min-w-0 flex-1">
                        <p className="break-all text-sm">{file.path}</p>
                        <p className="text-xs tabular-nums text-muted">{formatBytes(file.size)}</p>
                      </div>
                      {nowPlaying?.file.id === file.id && <Chip color="accent" size="sm" variant="soft">{tr('Playing', '播放中')}</Chip>}
                      {file.mediaKind !== 'Other' && (
                        <Button
                          aria-label={`${tr('Play', '播放')} ${file.path}`}
                          isPending={startingId === file.id}
                          onPress={() => { void play(file); }}
                          size="sm"
                          variant="secondary"
                        >
                          <Play aria-hidden="true" className="size-4" />{tr('Play', '播放')}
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

function FileIcon({ file }: { file: BtFile }) {
  const className = 'size-5 shrink-0 text-muted';
  if (file.mediaKind === 'Video') return <Video aria-hidden="true" className={className} />;
  if (file.mediaKind === 'Audio') return <Music aria-hidden="true" className={className} />;
  return <File aria-hidden="true" className={className} />;
}

function BtPlayer({ nowPlaying, onError }: { nowPlaying: NowPlaying; onError: () => void }) {
  const videoRef = useRef<HTMLVideoElement>(null);
  const desktop = isDesktopShell();
  const request = useMemo(() => ({
    loadId: nowPlaying.file.id,
    url: nowPlaying.url,
    serverOrigin: getApiBaseUrl(),
    startPositionTicks: 0,
    autoplay: true,
  }), [nowPlaying]);
  const noop = () => undefined;
  return (
    <div className="overflow-hidden rounded-lg bg-black shadow-sm">
      {desktop ? (
        <DesktopPlayerSurface onEnded={noop} onError={onError} onPhase={noop} request={request} title={nowPlaying.file.path} />
      ) : (
        <WebPlayerSurface
          onCanPlay={noop}
          onEnded={noop}
          onError={onError}
          onLoadedMetadata={noop}
          onPause={noop}
          onPlay={noop}
          onTimeUpdate={noop}
          src={nowPlaying.url}
          subtitles={null}
          title={nowPlaying.file.path}
          videoRef={videoRef}
        />
      )}
    </div>
  );
}
