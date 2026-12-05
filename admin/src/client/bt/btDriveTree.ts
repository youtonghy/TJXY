import type { BtDriveNode, BtFolder } from './btApi';

/** Folders in tree order with their depth, leaving out the moved folder and its subfolders. */
export function folderChoices(folders: readonly BtFolder[], moving: Pick<BtDriveNode, 'id' | 'kind'>): { folder: BtFolder; depth: number }[] {
  const children = new Map<string | null, BtFolder[]>();
  for (const folder of folders) {
    const siblings = children.get(folder.parentId) ?? [];
    siblings.push(folder);
    children.set(folder.parentId, siblings);
  }
  const result: { folder: BtFolder; depth: number }[] = [];
  const visit = (parent: string | null, depth: number) => {
    const items = [...(children.get(parent) ?? [])].sort((left, right) => left.name.localeCompare(right.name));
    for (const folder of items) {
      if (moving.kind === 'Folder' && folder.id === moving.id) continue;
      result.push({ folder, depth });
      visit(folder.id, depth + 1);
    }
  };
  visit(null, 0);
  return result;
}
