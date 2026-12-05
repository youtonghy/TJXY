import { Card, ProgressBar } from '@heroui/react';

import { useTranslate } from '../settings/i18n';
import { PageError } from '../ui/SystemPages';
import { BtTrafficChart } from './BtTrafficChart';
import { btStates, getBtOverview, openBtAdminEvents } from './btAdminApi';
import { formatBytes, formatRate } from './btFormat';
import { stateLabel } from './btLabels';
import { useBtLive } from './btLive';
import { useBtLoad } from './useBtLoad';

const POLL_MS = 30_000;

export function BtOverviewPanel() {
  const tr = useTranslate();
  const { value: overview, error, reload } = useBtLoad(getBtOverview, POLL_MS);
  const live = useBtLive(openBtAdminEvents);
  if (overview === null) {
    return error === null ? null : <PageError error={error} headingLevel={2} onRetry={() => { void reload(); }} />;
  }
  const disk = overview.disk;
  const diskUsed = disk === null || disk.totalBytes === 0 ? 0 : (disk.totalBytes - disk.availableBytes) / disk.totalBytes;
  return (
    <div className="space-y-6">
      <div className="grid gap-4 sm:grid-cols-2 xl:grid-cols-4">
        <Stat label={tr('Download speed', '下载速度')} value={formatRate(live.snapshot?.downloadRate ?? overview.downloadRate)} />
        <Stat label={tr('Upload speed', '上传速度')} value={formatRate(live.snapshot?.uploadRate ?? overview.uploadRate)} />
        <Stat
          detail={overview.pendingCleanupBytes > 0 ? `${formatBytes(overview.pendingCleanupBytes)} ${tr('waiting for cleanup', '等待清理')}` : undefined}
          label={tr('Stored torrents', '已存储种子')}
          value={formatBytes(overview.totalSize)}
        />
        <Card>
          <Card.Header>
            <Card.Description>{tr('Disk of the BT folder', 'BT 文件夹所在磁盘')}</Card.Description>
            <Card.Title className="tabular-nums">
              {disk === null ? '—' : `${formatBytes(disk.availableBytes)} ${tr('free', '可用')}`}
            </Card.Title>
          </Card.Header>
          {disk !== null && (
            <Card.Content>
              <ProgressBar aria-label={tr('Disk used', '磁盘已用')} color={diskUsed > 0.9 ? 'danger' : 'accent'} size="sm" value={diskUsed * 100}>
                <ProgressBar.Track><ProgressBar.Fill /></ProgressBar.Track>
              </ProgressBar>
              <p className="mt-1 text-xs text-muted tabular-nums">{`${formatBytes(disk.totalBytes - disk.availableBytes)} / ${formatBytes(disk.totalBytes)}`}</p>
            </Card.Content>
          )}
        </Card>
      </div>
      <div className="flex flex-wrap gap-2">
        {btStates.map((state) => (
          <span className="rounded-md border border-border px-3 py-1.5 text-sm" key={state}>
            {stateLabel(state, tr)} <span className="font-semibold tabular-nums">{overview.stateCounts[state] ?? 0}</span>
          </span>
        ))}
      </div>
      <BtTrafficChart days={overview.traffic.days} />
    </div>
  );
}

function Stat({ label, value, detail }: { label: string; value: string; detail?: string }) {
  return (
    <Card>
      <Card.Header>
        <Card.Description>{label}</Card.Description>
        <Card.Title className="tabular-nums">{value}</Card.Title>
      </Card.Header>
      {detail !== undefined && <Card.Content><p className="text-xs text-muted">{detail}</p></Card.Content>}
    </Card>
  );
}
