import {
  Alert,
  Button,
  FieldError,
  Input,
  Label,
  Skeleton,
  Switch,
  TextField,
} from '@heroui/react';
import {
  HardDriveDownload,
  KeyRound,
  RefreshCw,
  Save,
  ShieldCheck,
  Trash2,
  TriangleAlert,
  UserRound,
} from 'lucide-react';
import {
  EditBase,
  useDelete,
  useEditContext,
  useLogoutIfAccessDenied,
  useNotify,
  useRedirect,
  useRefresh,
  useUpdate,
} from 'ra-core';
import {
  useEffect,
  useRef,
  useState,
  type ReactNode,
  type SyntheticEvent,
} from 'react';

import type { UserRecord } from '../api/types';
import { useTranslate } from '../settings/i18n';
import { getBtUser, saveBtUser, type BtUserDetail } from '../bt/btAdminApi';
import { formatBytes, GIB, parseCountText, parseUnitText, toUnitText } from '../bt/btFormat';
import { AsyncContent } from '../ui/AsyncContent';
import { ConfirmDialog } from '../ui/ConfirmDialog';
import { PageHeader } from '../ui/PageHeader';
import { updateUserPassword, updateUserPolicy } from './userCommands';

interface PanelProps {
  record: UserRecord;
  onSaved: () => void | Promise<void>;
}

export function UserEdit() {
  return (
    <EditBase<UserRecord>
      disableAuthentication
      mutationMode="pessimistic"
      queryOptions={{ onError: () => undefined }}
      redirect={false}
      redirectOnError={false}
      resource="users"
    >
      <UserEditView />
    </EditBase>
  );
}

function UserEditView() {
  const {
    error,
    isFetching,
    isPending,
    record,
    refetch,
  } = useEditContext<UserRecord>();
  const refresh = useRefresh();
  const retry = () => { void refetch(); };

  return (
    <AsyncContent
      empty={null}
      error={error ?? null}
      hasData={record !== undefined}
      isEmpty={false}
      isPending={isPending}
      loading={<UserEditSkeleton />}
      onRetry={retry}
    >
      {record !== undefined && (
        <div aria-busy={isFetching || undefined} className="space-y-6">
          <PageHeader
            actions={(
              <Button
                isDisabled={isFetching}
                onPress={retry}
                variant="tertiary"
              >
                <RefreshCw aria-hidden="true" className="size-4" />
                Reload user
              </Button>
            )}
            breadcrumbs={[
              { label: 'Users', to: '/admin/users' },
              { label: `Edit ${record.Name}` },
            ]}
            description="Manage identity, access, credentials, and account lifecycle."
            title={`Edit ${record.Name}`}
          />

          <div
            className="max-w-3xl divide-y divide-border"
            key={recordRevision(record)}
          >
            <RenamePanel record={record} onSaved={refresh} />
            <PolicyPanel record={record} onSaved={refresh} />
            <BtAccessPanel record={record} />
            <PasswordPanel record={record} onSaved={refresh} />
            <DeletePanel record={record} />
          </div>
        </div>
      )}
    </AsyncContent>
  );
}

export function RenamePanel({ record, onSaved }: PanelProps) {
  const [name, setName] = useState(record.Name);
  const [update] = useUpdate<UserRecord>();
  const notify = useNotify();
  const [state, run] = useSectionCommand();
  const normalizedName = name.trim();

  const submit = (event: SyntheticEvent<HTMLFormElement, SubmitEvent>) => {
    event.preventDefault();
    void run(async () => {
      await update(
        'users',
        {
          id: record.id,
          data: { Name: normalizedName },
          previousData: record,
        },
        { mutationMode: 'pessimistic', returnPromise: true },
      );
      notify('User identity updated.', { type: 'success' });
      await onSaved();
    });
  };

  return (
    <CommandSection
      description="Update the display name used throughout the administrator workspace."
      icon={<UserRound aria-hidden="true" className="size-4" />}
      title="Identity"
    >
      <p className="break-all text-xs text-muted">{record.Id}</p>
      <form className="mt-4 max-w-lg space-y-4" onSubmit={submit}>
        <TextField fullWidth isRequired name="Name">
          <Label>Name</Label>
          <Input
            autoComplete="off"
            disabled={state.pending}
            onChange={(event) => { setName(event.currentTarget.value); }}
            value={name}
          />
        </TextField>
        <CommandError error={state.error} />
        <Button
          aria-busy={state.pending}
          isDisabled={state.pending || normalizedName.length === 0}
          type="submit"
        >
          <Save aria-hidden="true" className="size-4" />
          <span className="inline-flex min-h-5 items-center">Save identity</span>
        </Button>
      </form>
    </CommandSection>
  );
}

export function PolicyPanel({ record, onSaved }: PanelProps) {
  const [isAdministrator, setAdministrator] = useState(record.Policy.IsAdministrator);
  const [isDisabled, setDisabled] = useState(record.Policy.IsDisabled);
  const notify = useNotify();
  const [state, run] = useSectionCommand();

  const submit = (event: SyntheticEvent<HTMLFormElement, SubmitEvent>) => {
    event.preventDefault();
    void run(async () => {
      await updateUserPolicy(record.id, { isAdministrator, isDisabled });
      notify('User access policy updated.', { type: 'success' });
      await onSaved();
    });
  };

  return (
    <CommandSection
      description="Grant administrator capabilities or block this account from signing in."
      icon={<ShieldCheck aria-hidden="true" className="size-4" />}
      title="Access policy"
    >
      <form className="max-w-lg space-y-4" onSubmit={submit}>
        <div className="space-y-3">
          <PolicySwitch
            isDisabled={state.pending}
            isSelected={isAdministrator}
            label="Administrator"
            onChange={setAdministrator}
          />
          <PolicySwitch
            isDisabled={state.pending}
            isSelected={isDisabled}
            label="Disabled"
            onChange={setDisabled}
          />
        </div>
        <CommandError error={state.error} />
        <Button aria-busy={state.pending} isDisabled={state.pending} type="submit">
          <Save aria-hidden="true" className="size-4" />
          <span className="inline-flex min-h-5 items-center">Save access policy</span>
        </Button>
      </form>
    </CommandSection>
  );
}

export function BtAccessPanel({ record }: { record: UserRecord }) {
  const [detail, setDetail] = useState<BtUserDetail>();
  const [enabled, setEnabled] = useState(false);
  const [quota, setQuota] = useState('');
  const [maxActive, setMaxActive] = useState('');
  const [traffic, setTraffic] = useState('');
  const [loadFailed, setLoadFailed] = useState(false);
  const notify = useNotify();
  const tr = useTranslate();
  const [state, run] = useSectionCommand();
  const isAdministrator = record.Policy.IsAdministrator;

  useEffect(() => {
    let active = true;
    void getBtUser(record.id)
      .then((value) => {
        if (!active) return;
        setDetail(value);
        setEnabled(value.enabled);
        setQuota(toUnitText(value.quotaOverride, GIB));
        setMaxActive(value.maxActiveOverride === null ? '' : String(value.maxActiveOverride));
        setTraffic(toUnitText(value.trafficQuotaOverride, GIB));
      })
      .catch(() => { if (active) setLoadFailed(true); });
    return () => { active = false; };
  }, [record.id]);

  const quotaBytes = parseUnitText(quota, GIB);
  const maxActiveCount = parseCountText(maxActive);
  const trafficQuotaBytes = parseUnitText(traffic, GIB);
  const invalid = quotaBytes === undefined || maxActiveCount === undefined || trafficQuotaBytes === undefined;

  const submit = (event: SyntheticEvent<HTMLFormElement, SubmitEvent>) => {
    event.preventDefault();
    if (detail === undefined || quotaBytes === undefined || maxActiveCount === undefined || trafficQuotaBytes === undefined) return;
    void run(async () => {
      setDetail(await saveBtUser(record.id, enabled, { quotaBytes, maxActive: maxActiveCount, trafficQuotaBytes }));
      notify(tr('BT download access updated.', 'BT 下载权限已更新。'), { type: 'success' });
    });
  };

  return (
    <CommandSection
      description={isAdministrator
        ? tr('Administrators can always use BT downloads and have no quota.', '管理员始终可以使用 BT 下载，且不受配额限制。')
        : tr('Let this user add torrents and keep their files in their own cloud drive. Turning it off keeps their files.', '允许该用户添加种子，并在自己的网盘中保存文件。关闭后会保留其文件。')}
      icon={<HardDriveDownload aria-hidden="true" className="size-4" />}
      title={tr('BT downloads', 'BT 下载')}
    >
      <form className="max-w-lg space-y-4" noValidate onSubmit={submit}>
        {loadFailed ? (
          <CommandError error={new Error(tr('BT access could not be loaded.', '无法加载 BT 权限。'))} />
        ) : (
          <>
            <PolicySwitch
              isDisabled={state.pending || detail === undefined}
              isSelected={enabled}
              label={tr('Allow BT downloads', '允许 BT 下载')}
              onChange={setEnabled}
            />
            <div className="grid gap-4 sm:grid-cols-2">
              <TextField fullWidth isInvalid={quotaBytes === undefined} name="bt-quota">
                <Label>{tr('Storage quota (GiB)', '空间配额（GiB）')}</Label>
                <Input disabled={state.pending || detail === undefined} inputMode="decimal" onChange={(event) => { setQuota(event.currentTarget.value); }} placeholder={tr('Default', '默认')} value={quota} />
                <FieldError>{tr('Enter a number of GiB, or leave blank for the default.', '请输入 GiB 数，或留空使用默认值。')}</FieldError>
              </TextField>
              <TextField fullWidth isInvalid={maxActiveCount === undefined} name="bt-max-active">
                <Label>{tr('Active downloads at once', '同时下载数')}</Label>
                <Input disabled={state.pending || detail === undefined} inputMode="numeric" onChange={(event) => { setMaxActive(event.currentTarget.value); }} placeholder={tr('Default', '默认')} value={maxActive} />
                <FieldError>{tr('Enter a whole number, or leave blank for the default.', '请输入整数，或留空使用默认值。')}</FieldError>
              </TextField>
              <TextField fullWidth isInvalid={trafficQuotaBytes === undefined} name="bt-traffic">
                <Label>{tr('Monthly traffic (GiB)', '每月流量（GiB）')}</Label>
                <Input disabled={state.pending || detail === undefined} inputMode="decimal" onChange={(event) => { setTraffic(event.currentTarget.value); }} placeholder={tr('Default', '默认')} value={traffic} />
                <FieldError>{tr('Enter a number of GiB, or leave blank for the default.', '请输入 GiB 数，或留空使用默认值。')}</FieldError>
              </TextField>
            </div>
            {detail !== undefined && (
              <p className="text-sm text-muted">
                {tr(
                  `Using ${formatBytes(detail.usedBytes)} in ${String(detail.torrents)} torrents, ${String(detail.active)} downloading, ${formatBytes(detail.trafficUsedBytes)} traffic this month. Blank fields use the defaults from BT management.`,
                  `已用 ${formatBytes(detail.usedBytes)}，共 ${String(detail.torrents)} 个种子，${String(detail.active)} 个下载中，本月流量 ${formatBytes(detail.trafficUsedBytes)}。留空则使用 BT 管理中的默认值。`,
                )}
              </p>
            )}
          </>
        )}
        <CommandError error={state.error} />
        <Button aria-busy={state.pending} isDisabled={state.pending || detail === undefined || invalid} type="submit">
          <Save aria-hidden="true" className="size-4" />
          <span className="inline-flex min-h-5 items-center">{tr('Save BT access', '保存 BT 权限')}</span>
        </Button>
      </form>
    </CommandSection>
  );
}

const MIN_PASSWORD_LENGTH = 8;
const PASSWORD_TOO_SHORT = `The new password must be at least ${String(MIN_PASSWORD_LENGTH)} characters.`;

export function PasswordPanel({ record, onSaved }: PanelProps) {
  const [newPassword, setNewPassword] = useState('');
  const [confirmation, setConfirmation] = useState('');
  const [validation, setValidation] = useState<string>();
  const notify = useNotify();
  const [state, run] = useSectionCommand();

  const submit = (event: SyntheticEvent<HTMLFormElement, SubmitEvent>) => {
    event.preventDefault();
    if (newPassword !== confirmation) {
      setValidation('Passwords do not match.');
      return;
    }
    if (newPassword.length < MIN_PASSWORD_LENGTH) {
      setValidation(PASSWORD_TOO_SHORT);
      return;
    }
    setValidation(undefined);
    void run(async () => {
      await updateUserPassword(record.id, {
        newPassword,
        resetPassword: false,
      });
      setNewPassword('');
      setConfirmation('');
      notify('User password updated.', { type: 'success' });
      await onSaved();
    });
  };

  return (
    <CommandSection
      description="Replace the current credential. Changing it signs the user out everywhere and removes their passkeys."
      icon={<KeyRound aria-hidden="true" className="size-4" />}
      title="Password"
    >
      <form className="max-w-lg space-y-4" noValidate onSubmit={submit}>
        <TextField
          fullWidth
          isInvalid={validation !== undefined}
          isRequired
          name="new-password"
        >
          <Label>New password</Label>
          <Input
            autoComplete="new-password"
            disabled={state.pending}
            onChange={(event) => {
              setNewPassword(event.currentTarget.value);
              setValidation(undefined);
            }}
            type="password"
            value={newPassword}
          />
        </TextField>
        <TextField
          fullWidth
          isInvalid={validation !== undefined}
          isRequired
          name="confirm-password"
        >
          <Label>Confirm password</Label>
          <Input
            autoComplete="new-password"
            disabled={state.pending}
            onChange={(event) => {
              setConfirmation(event.currentTarget.value);
              setValidation(undefined);
            }}
            type="password"
            value={confirmation}
          />
          <FieldError>{validation}</FieldError>
        </TextField>
        <CommandError error={state.error} />
        <Button
          aria-busy={state.pending}
          isDisabled={state.pending || newPassword.length === 0}
          type="submit"
        >
          <Save aria-hidden="true" className="size-4" />
          <span className="inline-flex min-h-5 items-center">Save password</span>
        </Button>
      </form>
    </CommandSection>
  );
}

export function DeletePanel({ record }: { record: UserRecord }) {
  const [remove, { isPending }] = useDelete<UserRecord>();
  const [error, setError] = useState<unknown>();
  const runningRef = useRef(false);
  const logoutIfAccessDenied = useLogoutIfAccessDenied();
  const notify = useNotify();
  const redirect = useRedirect();
  const errorDescription = error === undefined
    ? undefined
    : commandErrorMessage(error, 'The last enabled administrator cannot be deleted.');

  const confirmDelete = async () => {
    if (runningRef.current) return;
    runningRef.current = true;
    setError(undefined);
    try {
      await remove(
        'users',
        { id: record.id, previousData: record },
        { mutationMode: 'pessimistic', returnPromise: true },
      );
      notify('User deleted.', { type: 'success' });
      redirect('list', 'users');
    } catch (caught) {
      if (!(await logoutIfAccessDenied(caught))) setError(caught);
      throw caught;
    } finally {
      runningRef.current = false;
    }
  };

  return (
    <CommandSection
      description="Permanently remove this account. The last enabled administrator is protected."
      icon={<Trash2 aria-hidden="true" className="size-4" />}
      title="Danger zone"
      tone="danger"
    >
      <ConfirmDialog
        confirmLabel="Delete user"
        description={(
          <>
            <strong className="font-semibold text-foreground">{record.Name}</strong> will lose access
            permanently. This cannot be undone.
          </>
        )}
        errorDescription={errorDescription}
        isPending={isPending}
        onConfirm={confirmDelete}
        title={`Delete ${record.Name}?`}
        trigger={(
          <Button variant="danger-soft">
            <Trash2 aria-hidden="true" className="size-4" />
            Delete user
          </Button>
        )}
      />
    </CommandSection>
  );
}

function PolicySwitch({
  isDisabled,
  isSelected,
  label,
  onChange,
}: {
  isDisabled: boolean;
  isSelected: boolean;
  label: string;
  onChange: (selected: boolean) => void;
}) {
  return (
    <Switch
      isDisabled={isDisabled}
      isSelected={isSelected}
      onChange={onChange}
    >
      <Switch.Content>
        <Switch.Control>
          <Switch.Thumb />
        </Switch.Control>
        {label}
      </Switch.Content>
    </Switch>
  );
}

function CommandSection({
  title,
  description,
  icon,
  tone = 'default',
  children,
}: {
  title: string;
  description: string;
  icon: ReactNode;
  tone?: 'default' | 'danger';
  children: ReactNode;
}) {
  return (
    <section className="py-7 first:pt-0">
      <div className="mb-5 flex items-start gap-3">
        <span className={tone === 'danger' ? 'mt-0.5 text-danger' : 'mt-0.5 text-accent'}>
          {icon}
        </span>
        <div>
          <h2 className={tone === 'danger' ? 'text-base font-semibold text-danger' : 'text-base font-semibold text-foreground'}>
            {title}
          </h2>
          <p className="mt-1 text-sm leading-6 text-muted">{description}</p>
        </div>
      </div>
      {children}
    </section>
  );
}

function CommandError({ error }: { error?: unknown }) {
  if (error === undefined) return null;
  return (
    <Alert role="alert" status="danger">
      <Alert.Indicator>
        <TriangleAlert aria-hidden="true" className="size-4" />
      </Alert.Indicator>
      <Alert.Content>
        <Alert.Title>The command could not be completed</Alert.Title>
        <Alert.Description>{commandErrorMessage(error)}</Alert.Description>
      </Alert.Content>
    </Alert>
  );
}

function useSectionCommand(): [
  { pending: boolean; error?: unknown },
  (command: () => Promise<void>) => Promise<boolean>,
] {
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<unknown>();
  const runningRef = useRef(false);
  const logoutIfAccessDenied = useLogoutIfAccessDenied();

  const run = async (command: () => Promise<void>) => {
    if (runningRef.current) return false;
    runningRef.current = true;
    setPending(true);
    setError(undefined);
    try {
      await command();
      return true;
    } catch (caught) {
      if (!(await logoutIfAccessDenied(caught))) setError(caught);
      return false;
    } finally {
      runningRef.current = false;
      setPending(false);
    }
  };

  return [{ pending, error }, run];
}

function commandErrorMessage(error: unknown, conflictMessage?: string): string {
  const status = statusOf(error);
  if (status === 409 && conflictMessage !== undefined) return conflictMessage;
  if (status === 400) return 'Check the submitted values and try again.';
  if (status === 403) return 'Administrator permission is required.';
  if (status === 404) return 'This user no longer exists.';
  return 'The server could not complete this command.';
}

function statusOf(error: unknown): number | undefined {
  if (typeof error !== 'object' || error === null || !('status' in error)) return undefined;
  return typeof error.status === 'number' ? error.status : undefined;
}

function recordRevision(record: UserRecord): string {
  return [
    record.id,
    record.Name,
    record.Policy.IsAdministrator,
    record.Policy.IsDisabled,
    record.HasConfiguredPassword,
  ].join(':');
}

function UserEditSkeleton() {
  return (
    <div aria-label="Loading user editor" className="max-w-3xl space-y-4" role="status">
      <Skeleton className="h-8 w-48 rounded-md" />
      <Skeleton className="h-20 w-full rounded-md" />
      <Skeleton className="h-20 w-full rounded-md" />
      <span className="sr-only">Loading user editor</span>
    </div>
  );
}
