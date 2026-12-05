import { ClientApiError } from '../api/clientApi';
import { BtApiError } from './btApi';

export type Translate = (english: string, chinese?: string) => string;

/** Translates a BT request failure; never shows raw server output. */
export function btErrorMessage(error: unknown, tr: Translate): string {
  if (error instanceof BtApiError) {
    switch (error.code) {
      case 'AccessDenied': return tr('BT downloads are not enabled for your account.', '你的账户未开通 BT 下载。');
      case 'NotConfigured': return tr('An administrator has not set up BT downloads yet.', '管理员尚未配置 BT 下载。');
      case 'Removing': return tr('This torrent is being removed. Try again in a moment.', '该种子正在被移除，请稍后再试。');
      case 'InLibrary': return tr('This torrent is already being downloaded into a media library.', '该种子已在下载到媒体库中。');
      case 'InOtherFolder': return tr('The downloader already has this torrent in another folder.', '下载器中已有该种子，但保存在其他位置。');
      case 'ClientDisabled': return tr('The downloader is disabled. Ask an administrator.', '下载器已停用，请联系管理员。');
      case 'InvalidTorrent': return tr('This magnet link or torrent file is not valid.', '磁力链接或种子文件无效。');
      case 'Rejected': return tr('The downloader rejected this torrent.', '下载器拒绝了该种子。');
      case 'AuthenticationFailed':
      case 'Unreachable': return tr('The downloader cannot be reached right now.', '暂时无法连接下载器。');
      case 'FileUnavailable': return tr('The file is not available on the server.', '服务器上找不到该文件。');
      case 'NotFound': return tr('This item is no longer in your drive.', '该项目已不在你的网盘中。');
      case 'QuotaExceeded': return tr('This torrent does not fit in your storage quota. Remove some torrents first.', '该种子超出你的容量配额，请先移除一些种子。');
      case 'TooManyActive': return tr('You have reached the number of downloads allowed at once. Wait for one to finish.', '同时下载的种子数已达上限，请等待其他下载完成。');
      case 'TrafficExceeded': return tr('You used up this month\'s download traffic. New downloads start again next month or when an administrator raises your quota.', '本月下载流量已用完。下月或管理员调高配额后才能开始新的下载。');
      case 'NotRetryable': return tr('Only failed tasks can be retried.', '只有失败的任务可以重试。');
      case 'NotComplete': return tr('This file has not finished downloading yet.', '该文件还没下载完。');
      case 'NameTaken': return tr('This folder already has an item with that name.', '该文件夹中已有同名项目。');
      case 'InvalidName': return tr('Names cannot be empty or contain slashes.', '名称不能为空，也不能包含斜杠。');
      case 'InvalidInput': return tr('This change is not possible. A folder cannot be moved into itself.', '无法这样修改。文件夹不能移动到自身内部。');
      case 'NotYetAvailable': return tr('This part has not been downloaded yet. Try again in a moment.', '这一部分还没下载好，请稍后再试。');
      default: break;
    }
  }
  if (error instanceof ClientApiError) {
    if (error.kind === 'network') return tr('The server cannot be reached.', '无法连接服务器。');
    if (error.kind === 'not-found') return tr('This content is no longer available.', '内容已不可用。');
  }
  return tr('The request could not be completed.', '请求未能完成。');
}

export function btProblemLabel(problem: string, tr: Translate): string {
  switch (problem) {
    case 'Unreachable': return tr('Downloader offline', '下载器离线');
    case 'AuthenticationFailed': return tr('Downloader sign-in failed', '下载器认证失败');
    case 'InvalidResponse': return tr('Unexpected downloader response', '下载器响应异常');
    case 'ClientDisabled': return tr('Downloader disabled', '下载器已停用');
    case 'TorrentError': return tr('The downloader reported an error', '下载器报告错误');
    case 'RemovedFromClient': return tr('Removed in the downloader', '已在下载器中被删除');
    case 'PathUnavailable': return tr('Downloaded files are not visible to the server', '服务器看不到已下载的文件');
    default: return tr('Something went wrong', '出现问题');
  }
}
