import type { StatusTone } from '../ui/StatusChip';
import type { BtSpaceTorrent, BtState } from './btAdminApi';

export type Translate = (english: string, chinese?: string) => string;

export const stateTones: Record<BtState, StatusTone> = {
  Downloading: 'accent',
  Completed: 'success',
  Failed: 'danger',
  Missing: 'warning',
  Removing: 'neutral',
};

export function stateLabel(state: BtState, tr: Translate): string {
  const labels: Record<BtState, [string, string]> = {
    Downloading: ['Downloading', '下载中'],
    Completed: ['Completed', '已完成'],
    Failed: ['Failed', '失败'],
    Missing: ['Missing', '已丢失'],
    Removing: ['Removing', '移除中'],
  };
  return tr(...labels[state]);
}

/** Status text that also reflects pausing and quota. */
export function torrentStatus(torrent: BtSpaceTorrent, tr: Translate): { label: string; tone: StatusTone } {
  if (torrent.state === 'Downloading' && torrent.paused) {
    return { label: torrent.overQuota ? tr('Paused: over quota', '已暂停：超出配额') : tr('Paused', '已暂停'), tone: 'warning' };
  }
  if (torrent.state === 'Downloading' && torrent.quotaPaused) {
    return { label: tr('Paused: traffic used up', '已暂停：流量用完'), tone: 'warning' };
  }
  if (torrent.state === 'Completed' && torrent.detached) {
    return { label: tr('Completed, not seeding', '已完成，未做种'), tone: 'success' };
  }
  return { label: stateLabel(torrent.state, tr), tone: stateTones[torrent.state] };
}

export function problemLabel(problem: string, tr: Translate): string {
  const labels: Record<string, [string, string]> = {
    Unreachable: ['Downloader offline', '下载器离线'],
    AuthenticationFailed: ['Downloader rejected the credentials', '下载器认证失败'],
    InvalidResponse: ['Unexpected downloader response', '下载器返回异常'],
    ClientDisabled: ['Downloader disabled', '下载器已停用'],
    TorrentError: ['The downloader reported an error', '下载器报告了错误'],
    RemovedFromClient: ['Removed from the downloader', '已在下载器中移除'],
    PathUnavailable: ['TJXY cannot see the download folder; check the path mapping', 'TJXY 看不到下载目录，请检查路径映射'],
  };
  const label = labels[problem];
  return label === undefined ? problem : tr(...label);
}
