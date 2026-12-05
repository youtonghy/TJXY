import { Alert, Card, ProgressBar } from '@heroui/react';
import { useEffect, useState } from 'react';
import { Pie, PieChart, ResponsiveContainer, Tooltip } from 'recharts';

import { formatBytes } from '../../bt/btFormat';
import { useTranslate } from '../../settings/i18n';
import { getBtSpace, type BtMediaKind, type BtSpace } from './btApi';
import { useBtDrive } from './btDriveContext';
import { btErrorMessage } from './btMessages';

const KIND_COLORS: Record<BtMediaKind, string> = {
  Video: 'var(--accent)',
  Audio: 'var(--success)',
  Other: 'var(--warning)',
};
const TOP_TORRENTS = 10;

export function BtSpacePage() {
  const tr = useTranslate();
  const { quota } = useBtDrive();
  const [space, setSpace] = useState<BtSpace>();
  const [error, setError] = useState<unknown>();

  useEffect(() => {
    let active = true;
    void getBtSpace()
      .then((next) => { if (active) { setSpace(next); setError(undefined); } })
      .catch((reason: unknown) => { if (active) setError(reason); });
    return () => { active = false; };
  }, []);

  if (space === undefined) {
    return error === undefined ? null : <Alert role="alert" status="danger"><Alert.Content><Alert.Description>{btErrorMessage(error, tr)}</Alert.Description></Alert.Content></Alert>;
  }
  const limit = space.exempt ? null : space.quotaBytes;
  const fraction = limit === null ? 0 : limit === 0 ? 1 : Math.min(1, space.usedBytes / limit);
  const kindLabels: Record<BtMediaKind, string> = { Video: tr('Video', '视频'), Audio: tr('Audio', '音频'), Other: tr('Other', '其他') };
  const kinds = space.kinds.filter((kind) => kind.bytes > 0).map((kind) => ({ ...kind, fill: KIND_COLORS[kind.mediaKind] }));
  const maxActive = quota?.exempt === false ? quota.maxActive : null;
  const torrents = [...space.torrents].sort((left, right) => right.bytes - left.bytes).slice(0, TOP_TORRENTS);
  return (
    <div className="space-y-6">
      <Card>
        <Card.Header>
          <Card.Description>{tr('Space used', '已用空间')}</Card.Description>
          <Card.Title className="text-2xl tabular-nums">
            {formatBytes(space.usedBytes)}
            <span className="text-base font-normal text-muted">{` / ${limit === null ? tr('unlimited', '不限') : formatBytes(limit)}`}</span>
          </Card.Title>
        </Card.Header>
        <Card.Content className="space-y-2">
          {limit !== null && (
            <ProgressBar aria-label={tr('Space used', '已用空间')} color={fraction >= 1 ? 'danger' : fraction > 0.85 ? 'warning' : 'accent'} size="sm" value={fraction * 100}>
              <ProgressBar.Track><ProgressBar.Fill /></ProgressBar.Track>
            </ProgressBar>
          )}
          <p className="text-sm text-muted">
            {tr('Every file in your drive counts with its full size, even when someone else has it too. Deleting a file frees its space right away.', '网盘中的每个文件都按完整大小计入，即使别人也有同一文件。删除文件后空间会立即释放。')}
            {maxActive !== null && ` ${tr(`Up to ${String(maxActive)} downloads at once.`, `最多同时下载 ${String(maxActive)} 个任务。`)}`}
          </p>
        </Card.Content>
      </Card>
      <div className="grid gap-6 lg:grid-cols-[minmax(0,20rem)_1fr]">
        <Card>
          <Card.Header><Card.Title>{tr('By file type', '按文件类型')}</Card.Title></Card.Header>
          <Card.Content>
            {kinds.length === 0 ? (
              <p className="py-6 text-center text-sm text-muted">{tr('No files yet.', '还没有文件。')}</p>
            ) : (
              <>
                <div aria-label={tr('Space by file type', '按文件类型的空间占用')} className="h-48 w-full" role="img">
                  <ResponsiveContainer height="100%" width="100%">
                    <PieChart>
                      <Pie data={kinds} dataKey="bytes" innerRadius="60%" nameKey="mediaKind" outerRadius="90%" paddingAngle={2} stroke="none" />
                      <Tooltip formatter={(value, name) => [formatBytes(Number(value ?? 0)), kindLabels[name as BtMediaKind]]} />
                    </PieChart>
                  </ResponsiveContainer>
                </div>
                <ul className="mt-3 space-y-1.5 text-sm">
                  {kinds.map((kind) => (
                    <li className="flex items-center justify-between gap-3" key={kind.mediaKind}>
                      <span className="inline-flex items-center gap-2">
                        <span className="size-2.5 rounded-sm" style={{ backgroundColor: KIND_COLORS[kind.mediaKind] }} />
                        {kindLabels[kind.mediaKind]}
                        <span className="text-xs text-muted">{tr(`${String(kind.files)} files`, `${String(kind.files)} 个文件`)}</span>
                      </span>
                      <span className="tabular-nums text-muted">{formatBytes(kind.bytes)}</span>
                    </li>
                  ))}
                </ul>
              </>
            )}
          </Card.Content>
        </Card>
        <Card>
          <Card.Header><Card.Title>{tr('Largest downloads', '占用最大的下载')}</Card.Title></Card.Header>
          <Card.Content>
            {torrents.length === 0 ? (
              <p className="py-6 text-center text-sm text-muted">{tr('Nothing stored yet.', '还没有存储内容。')}</p>
            ) : (
              <ul aria-label={tr('Largest downloads', '占用最大的下载')} className="space-y-3">
                {torrents.map((torrent) => (
                  <li className="space-y-1" key={torrent.torrentId}>
                    <div className="flex items-baseline justify-between gap-3 text-sm">
                      <span className="min-w-0 truncate" title={torrent.name}>{torrent.name}</span>
                      <span className="shrink-0 tabular-nums text-muted">{formatBytes(torrent.bytes)}</span>
                    </div>
                    <div aria-hidden="true" className="h-1.5 overflow-hidden rounded-full bg-default">
                      <div className="h-full rounded-full bg-accent" style={{ width: `${String(space.usedBytes === 0 ? 0 : Math.max(1, (torrent.bytes / space.usedBytes) * 100))}%` }} />
                    </div>
                  </li>
                ))}
              </ul>
            )}
          </Card.Content>
        </Card>
      </div>
    </div>
  );
}
