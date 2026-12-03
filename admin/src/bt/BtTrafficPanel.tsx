import { Card, ListBox, Select, Table } from '@heroui/react';
import { useCallback, useState } from 'react';
import { Bar, BarChart, CartesianGrid, ResponsiveContainer, Tooltip, XAxis, YAxis } from 'recharts';

import { useTranslate } from '../settings/i18n';
import { PageError } from '../ui/SystemPages';
import { getBtTraffic, type BtTraffic } from './btAdminApi';
import { formatBytes } from './btFormat';
import { useBtLoad } from './useBtLoad';

const RANGES = [7, 30, 90, 365] as const;

export function BtTrafficPanel() {
  const tr = useTranslate();
  const [days, setDays] = useState<number>(30);
  const fetcher = useCallback((signal: AbortSignal) => getBtTraffic(days, signal), [days]);
  const { value: traffic, error, reload } = useBtLoad(fetcher);
  const totals = traffic?.days.reduce(
    (sum, day) => ({
      downloaded: sum.downloaded + day.downloadedBytes,
      uploaded: sum.uploaded + day.uploadedBytes,
      stream: sum.stream + day.streamBytes,
    }),
    { downloaded: 0, uploaded: 0, stream: 0 },
  );
  return (
    <section className="space-y-6">
      <Select
        aria-label={tr('Period', '时段')}
        className="w-44"
        onChange={(key) => { const next = RANGES.find((item) => String(item) === key); if (next !== undefined) setDays(next); }}
        value={String(days)}
      >
        <Select.Trigger><Select.Value /><Select.Indicator /></Select.Trigger>
        <Select.Popover>
          <ListBox>
            {RANGES.map((item) => {
              const label = `${tr('Last', '最近')} ${String(item)} ${tr('days', '天')}`;
              return <ListBox.Item id={String(item)} key={item} textValue={label}>{label}<ListBox.ItemIndicator /></ListBox.Item>;
            })}
          </ListBox>
        </Select.Popover>
      </Select>
      {traffic === null || totals === undefined ? (
        error !== null && <PageError error={error} headingLevel={2} onRetry={() => { void reload(); }} />
      ) : (
        <>
          <div className="grid gap-4 sm:grid-cols-3">
            <Total label={tr('Downloaded', '下载')} value={totals.downloaded} />
            <Total label={tr('Uploaded', '上传')} value={totals.uploaded} />
            <Total label={tr('Streamed to users', '用户播放')} value={totals.stream} />
          </div>
          <BtTrafficChart traffic={traffic} />
          <div className="space-y-3">
            <h2 className="text-lg font-semibold">{tr('Streaming by user', '按用户统计播放流量')}</h2>
            {traffic.users.length === 0 ? (
              <div className="rounded-lg border border-dashed border-border p-6 text-center text-sm text-muted">{tr('Nobody streamed in this period.', '这段时间没有人播放。')}</div>
            ) : (
              <Table variant="secondary">
                <Table.ScrollContainer className="overflow-auto">
                  <Table.Content aria-label={tr('Streaming by user', '按用户统计播放流量')} className="min-w-[24rem]">
                    <Table.Header>
                      <Table.Column isRowHeader>{tr('User', '用户')}</Table.Column>
                      <Table.Column className="text-right">{tr('Streamed', '播放流量')}</Table.Column>
                    </Table.Header>
                    <Table.Body>
                      {traffic.users.map((user) => (
                        <Table.Row id={user.userId} key={user.userId}>
                          <Table.Cell>{user.username ?? tr('Deleted user', '已删除的用户')}</Table.Cell>
                          <Table.Cell><span className="block text-right tabular-nums">{formatBytes(user.streamBytes)}</span></Table.Cell>
                        </Table.Row>
                      ))}
                    </Table.Body>
                  </Table.Content>
                </Table.ScrollContainer>
              </Table>
            )}
          </div>
        </>
      )}
    </section>
  );
}

function Total({ label, value }: { label: string; value: number }) {
  return (
    <Card>
      <Card.Header>
        <Card.Description>{label}</Card.Description>
        <Card.Title className="tabular-nums">{formatBytes(value)}</Card.Title>
      </Card.Header>
    </Card>
  );
}

/** Daily download, upload and streaming bytes. */
export function BtTrafficChart({ traffic }: { traffic: BtTraffic }) {
  const tr = useTranslate();
  const series = [
    { key: 'downloadedBytes', label: tr('Downloaded', '下载'), color: 'var(--accent)' },
    { key: 'uploadedBytes', label: tr('Uploaded', '上传'), color: 'var(--success)' },
    { key: 'streamBytes', label: tr('Streamed', '播放'), color: 'var(--warning)' },
  ] as const;
  const data = traffic.days.map((day) => ({
    label: day.day.slice(5),
    downloadedBytes: day.downloadedBytes,
    uploadedBytes: day.uploadedBytes,
    streamBytes: day.streamBytes,
  }));
  return (
    <Card>
      <Card.Header>
        <Card.Title>{tr('Daily traffic', '每日流量')}</Card.Title>
        <Card.Description>{tr('Download and upload of the BT downloader, and bytes streamed to users (UTC days).', 'BT 下载器的下载、上传量，以及向用户播放的字节数（按 UTC 日期）。')}</Card.Description>
      </Card.Header>
      <Card.Content>
        <div aria-label={tr('Daily traffic chart', '每日流量图表')} className="h-64 w-full" role="img">
          <ResponsiveContainer height="100%" width="100%">
            <BarChart data={data} margin={{ left: 8, right: 8, top: 8 }}>
              <CartesianGrid stroke="var(--border)" strokeDasharray="3 3" vertical={false} />
              <XAxis dataKey="label" fontSize={11} stroke="var(--muted)" tickLine={false} />
              <YAxis fontSize={11} stroke="var(--muted)" tickFormatter={(value: number) => formatBytes(value)} tickLine={false} width={72} />
              <Tooltip
                contentStyle={tooltipStyle}
                cursor={{ fill: 'var(--default)', opacity: 0.45 }}
                formatter={(value, name) => [formatBytes(Number(value ?? 0)), series.find((item) => item.key === name)?.label ?? String(name)]}
              />
              {series.map((item) => (
                <Bar dataKey={item.key} fill={item.color} key={item.key} maxBarSize={18} radius={[3, 3, 0, 0]} />
              ))}
            </BarChart>
          </ResponsiveContainer>
        </div>
        <div className="mt-3 flex flex-wrap items-center gap-5 text-xs text-muted">
          {series.map((item) => (
            <span className="inline-flex items-center gap-1.5" key={item.key}>
              <span className="size-2.5 rounded-sm" style={{ backgroundColor: item.color }} />{item.label}
            </span>
          ))}
        </div>
      </Card.Content>
    </Card>
  );
}

const tooltipStyle = {
  background: 'var(--surface)',
  border: '1px solid var(--border)',
  borderRadius: '0.5rem',
  color: 'var(--foreground)',
  fontSize: '0.75rem',
};
