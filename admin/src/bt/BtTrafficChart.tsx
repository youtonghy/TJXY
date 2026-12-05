import { Card } from '@heroui/react';
import { Bar, BarChart, CartesianGrid, ResponsiveContainer, Tooltip, XAxis, YAxis } from 'recharts';

import { useTranslate } from '../settings/i18n';
import { formatBytes } from './btFormat';

export interface BtTrafficDay {
  day: string;
  downloadedBytes: number;
  uploadedBytes: number;
  streamBytes: number;
}

/** Daily download, upload and streaming bytes. */
export function BtTrafficChart({ days, description, streamLabel }: { days: readonly BtTrafficDay[]; description?: string; streamLabel?: string }) {
  const tr = useTranslate();
  const series = [
    { key: 'downloadedBytes', label: tr('Downloaded', '下载'), color: 'var(--accent)' },
    { key: 'uploadedBytes', label: tr('Uploaded', '上传'), color: 'var(--success)' },
    { key: 'streamBytes', label: streamLabel ?? tr('Streamed', '播放'), color: 'var(--warning)' },
  ] as const;
  const data = days.map((day) => ({
    label: day.day.slice(5),
    downloadedBytes: day.downloadedBytes,
    uploadedBytes: day.uploadedBytes,
    streamBytes: day.streamBytes,
  }));
  return (
    <Card>
      <Card.Header>
        <Card.Title>{tr('Daily traffic', '每日流量')}</Card.Title>
        <Card.Description>{description ?? tr('Download and upload of the BT downloader, and bytes streamed to users (UTC days).', 'BT 下载器的下载、上传量，以及向用户播放的字节数（按 UTC 日期）。')}</Card.Description>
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
