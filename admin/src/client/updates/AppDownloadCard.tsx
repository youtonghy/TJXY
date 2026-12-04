import { Alert, Button, Card } from '@heroui/react';
import { Check, Copy, Download } from 'lucide-react';
import { useEffect, useState } from 'react';
import { createClientDownloadLink, listAvailableClientReleases, type ClientPlatform, type ClientRelease } from '../../clientReleases/clientReleaseApi';
import { formatBytes } from '../../clientReleases/releaseFormat';
import { getApiBaseUrl, isDesktopShell, resolveApiUrl } from '../api/apiBase';
import { useTranslate } from '../../settings/i18n';
import { detectPlatform, orderReleases } from './appDownload';
import { getNativeUpdater } from './nativeUpdater';

const PLATFORM_LABELS: Record<ClientPlatform, string> = { windows: 'Windows', macos: 'macOS', linux: 'Linux', android: 'Android', ios: 'iOS' };

/** Lets signed-in browser users download the desktop or Android app published on this server. */
export function AppDownloadCard() {
  // Native shells already offer in-app updates.
  if (getNativeUpdater() !== null || isDesktopShell()) return null;
  return <DownloadCard />;
}

function DownloadCard() {
  const tr = useTranslate();
  const [items, setItems] = useState<ClientRelease[]>([]);
  const [pendingId, setPendingId] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  const [copied, setCopied] = useState(false);
  const platform = typeof navigator === 'undefined' ? null : detectPlatform(navigator.userAgent, navigator.maxTouchPoints);
  const serverAddress = getApiBaseUrl();

  useEffect(() => {
    const controller = new AbortController();
    // The card is optional: when nothing is published or the request fails it stays hidden.
    listAvailableClientReleases(controller.signal).then(setItems).catch(() => { setItems([]); });
    return () => { controller.abort(); };
  }, []);

  if (items.length === 0) return null;
  const ordered = orderReleases(items, platform);
  const [first, ...others] = ordered;
  const recommended = platform !== null && first?.platform === platform ? first : null;
  const rest = recommended === null ? ordered : others;

  const download = async (release: ClientRelease) => {
    setPendingId(release.id); setFailed(false);
    try {
      const link = await createClientDownloadLink(release.id);
      const anchor = document.createElement('a');
      anchor.href = resolveApiUrl(link.url);
      anchor.download = release.fileName;
      anchor.rel = 'noopener';
      document.body.append(anchor);
      anchor.click();
      anchor.remove();
    } catch { setFailed(true); }
    finally { setPendingId(null); }
  };

  const copyAddress = async () => {
    try { await navigator.clipboard.writeText(serverAddress); setCopied(true); window.setTimeout(() => { setCopied(false); }, 2_000); }
    catch { setCopied(false); }
  };

  const label = (release: ClientRelease) => `${PLATFORM_LABELS[release.platform]}${release.arch === 'universal' ? '' : ` · ${release.arch}`}`;

  return (
    <Card>
      <Card.Header>
        <Card.Title>{tr('Get the TJXY app', '下载 TJXY 客户端')}</Card.Title>
        <Card.Description>{tr('Install the app, then sign in with this server address. It keeps itself up to date from this server.', '安装客户端后，用下面的服务器地址登录。客户端会自动从本服务器获取更新。')}</Card.Description>
      </Card.Header>
      <Card.Content className="space-y-3">
        <div className="flex flex-wrap items-center gap-2">
          {recommended !== null && (
            <Button isPending={pendingId === recommended.id} onPress={() => { void download(recommended); }}>
              <Download aria-hidden="true" className="size-4" />
              {tr('Download for', '下载')} {label(recommended)}
              <span className="text-xs opacity-80">{recommended.version} · {formatBytes(recommended.size)}</span>
            </Button>
          )}
          {rest.map((release) => (
            <Button aria-label={`${tr('Download for', '下载')} ${label(release)} ${release.version}`} isPending={pendingId === release.id} key={release.id} onPress={() => { void download(release); }} size="sm" variant="secondary">
              <Download aria-hidden="true" className="size-4" />{label(release)}
            </Button>
          ))}
        </div>
        {items.some((release) => release.platform === 'ios') && <p className="text-xs text-muted">{tr('The iOS package is unsigned. Sign and install it with a sideloading tool such as AltStore, SideStore, or ESign; how long it keeps working depends on your signing certificate.', 'iOS 安装包未签名，请用 AltStore、SideStore、轻松签等侧载工具签名后安装；可使用多久取决于你的签名证书。')}</p>}
        {serverAddress.length > 0 && (
          <div className="flex flex-wrap items-center gap-2 text-sm">
            <span className="text-muted">{tr('Server address', '服务器地址')}</span>
            <code className="rounded bg-default px-2 py-0.5">{serverAddress}</code>
            <Button aria-label={tr('Copy server address', '复制服务器地址')} isIconOnly onPress={() => { void copyAddress(); }} size="sm" variant="ghost">
              {copied ? <Check aria-hidden="true" className="size-4" /> : <Copy aria-hidden="true" className="size-4" />}
            </Button>
          </div>
        )}
        {failed && <Alert role="alert" status="danger"><Alert.Content><Alert.Title>{tr('The download could not be started. Try again.', '无法开始下载，请重试。')}</Alert.Title></Alert.Content></Alert>}
      </Card.Content>
    </Card>
  );
}
