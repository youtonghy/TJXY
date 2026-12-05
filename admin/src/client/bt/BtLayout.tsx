import { Alert, Card, Skeleton } from '@heroui/react';
import { ArrowDownToLine, Download, FolderOpen, Gauge, HardDrive } from 'lucide-react';
import { useCallback, useEffect, useState } from 'react';
import { NavLink, Outlet } from 'react-router-dom';

import { formatBytes, formatRate } from '../../bt/btFormat';
import { useBtLive } from '../../bt/btLive';
import { useTranslate } from '../../settings/i18n';
import { getBtQuota, getBtStatus, openBtEvents, type BtQuota, type BtStatus } from './btApi';
import type { BtDriveContext } from './btDriveContext';
import { btErrorMessage } from './btMessages';

const QUOTA_REFRESH_MS = 30_000;

/** The cloud drive: a status strip, the page navigation and the current page. */
export function BtLayout() {
  const tr = useTranslate();
  const [status, setStatus] = useState<BtStatus>();
  const [quota, setQuota] = useState<BtQuota | null>(null);
  const [error, setError] = useState<unknown>();
  const [quotaKey, setQuotaKey] = useState(0);
  const reloadQuota = useCallback(() => { setQuotaKey((key) => key + 1); }, []);
  const live = useBtLive(status?.enabled === true ? openBtEvents : null);

  useEffect(() => {
    let active = true;
    void getBtStatus()
      .then((next) => { if (active) { setStatus(next); setError(undefined); } })
      .catch((reason: unknown) => { if (active) setError(reason); });
    return () => { active = false; };
  }, []);

  useEffect(() => {
    if (status?.enabled !== true) return undefined;
    let active = true;
    void getBtQuota()
      .then((next) => { if (active) setQuota(next); })
      .catch(() => undefined);
    const timer = window.setTimeout(reloadQuota, QUOTA_REFRESH_MS);
    return () => { active = false; window.clearTimeout(timer); };
  }, [status?.enabled, quotaKey, reloadQuota]);

  const tabs = [
    { to: 'files', label: tr('Files', '文件'), icon: FolderOpen },
    { to: 'downloads', label: tr('Downloads', '下载管理'), icon: Download },
    { to: 'traffic', label: tr('Traffic', '流量'), icon: Gauge },
    { to: 'space', label: tr('Space', '空间'), icon: HardDrive },
  ];

  if (error !== undefined) {
    return <Alert role="alert" status="danger"><Alert.Content><Alert.Description>{btErrorMessage(error, tr)}</Alert.Description></Alert.Content></Alert>;
  }
  if (status === undefined) {
    return <div className="space-y-4"><Skeleton className="h-9 w-48 rounded-lg" /><Skeleton className="h-20 w-full rounded-xl" /></div>;
  }
  if (!status.enabled) {
    return (
      <Card>
        <Card.Content className="py-10 text-center text-muted">
          {tr('The cloud drive is not enabled for your account. Ask an administrator to turn it on.', '你的账户未开通网盘，请联系管理员开通。')}
        </Card.Content>
      </Card>
    );
  }

  const context: BtDriveContext = { status, quota, live, reloadQuota };
  const downloading = live.snapshot?.torrents.filter((torrent) => torrent.state === 'Downloading').length;
  return (
    <div className="space-y-6">
      <header className="space-y-4">
        <div>
          <h1 className="text-3xl font-semibold">{tr('Cloud drive', '网盘')}</h1>
          <p className="mt-1 text-sm text-muted">
            {tr('Your private space for torrents. Organizing files here never touches the downloaded data, and a torrent someone else already has is shared instead of downloaded again.', '你的私人种子空间。在这里整理文件不会改动已下载的数据；别人已有的同一种子会直接共享，不会重复下载。')}
          </p>
        </div>
        <div aria-label={tr('Drive status', '网盘状态')} className="grid gap-3 sm:grid-cols-3" role="group">
          <StatusTile
            detail={downloading === undefined ? undefined : `${String(downloading)} ${tr('downloading', '个下载中')}`}
            icon={ArrowDownToLine}
            label={tr('Download speed', '下载速度')}
            value={live.snapshot === null ? '—' : formatRate(live.snapshot.downloadRate)}
          />
          <StatusTile
            fraction={quota === null || quota.exempt ? null : ratio(quota.usedBytes, quota.quotaBytes)}
            icon={HardDrive}
            label={tr('Space used', '已用空间')}
            value={quota === null ? '—' : withLimit(quota.usedBytes, quota.exempt ? null : quota.quotaBytes, tr)}
          />
          <StatusTile
            fraction={quota === null || quota.exempt ? null : ratio(quota.trafficUsedBytes, quota.trafficQuotaBytes)}
            icon={Gauge}
            label={tr('Traffic this month', '本月流量')}
            value={quota === null ? '—' : withLimit(quota.trafficUsedBytes, quota.exempt ? null : quota.trafficQuotaBytes, tr)}
          />
        </div>
        {!status.configured && (
          <Alert status="warning">
            <Alert.Content><Alert.Description>{tr('An administrator has not set up the drive yet, so new downloads cannot be added.', '管理员尚未配置网盘，暂时无法添加新的下载。')}</Alert.Description></Alert.Content>
          </Alert>
        )}
        <nav aria-label={tr('Cloud drive', '网盘')} className="flex gap-1 overflow-x-auto overflow-y-hidden border-b border-separator">
          {tabs.map(({ to, label, icon: Icon }) => (
            <NavLink
              className={({ isActive }) => `inline-flex h-10 items-center gap-2 whitespace-nowrap border-b-2 px-4 text-sm font-medium transition-colors ${isActive ? 'border-accent text-foreground' : 'border-transparent text-muted hover:text-foreground'}`}
              key={to}
              to={to}
            >
              <Icon aria-hidden="true" className="size-4" />{label}
            </NavLink>
          ))}
        </nav>
      </header>
      <Outlet context={context} />
    </div>
  );
}

function StatusTile({ icon: Icon, label, value, detail, fraction = null }: {
  icon: typeof HardDrive;
  label: string;
  value: string;
  detail?: string;
  fraction?: number | null;
}) {
  return (
    <Card className="gap-2">
      <div className="flex items-center gap-2 text-sm text-muted">
        <Icon aria-hidden="true" className="size-4" />{label}
      </div>
      <p className="text-lg font-semibold tabular-nums">{value}</p>
      {fraction !== null && (
        <div aria-hidden="true" className="h-1.5 overflow-hidden rounded-full bg-default">
          <div
            className={`h-full rounded-full ${fraction >= 1 ? 'bg-danger' : fraction > 0.85 ? 'bg-warning' : 'bg-accent'}`}
            style={{ width: `${String(Math.min(100, fraction * 100))}%` }}
          />
        </div>
      )}
      {detail !== undefined && <p className="text-xs text-muted">{detail}</p>}
    </Card>
  );
}

function ratio(used: number, limit: number | null): number | null {
  if (limit === null) return null;
  return limit === 0 ? 1 : used / limit;
}

function withLimit(used: number, limit: number | null, tr: (english: string, chinese?: string) => string): string {
  return `${formatBytes(used)} / ${limit === null ? tr('unlimited', '不限') : formatBytes(limit)}`;
}
