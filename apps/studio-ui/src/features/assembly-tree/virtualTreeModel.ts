/**
 * Page state for the virtual assembly tree.
 *
 * The host keeps the full tree. This module only stores one window of rows,
 * so a 10,000-instance assembly never becomes 10,000 React objects.
 * It has no DOM or React imports, and Node can test every transition directly.
 */
import type {
  CadSessionTransport,
  HlodLevel,
  PrototypeChunkMap,
  RoiInterfaceDigest,
  VirtualTreeNode,
} from "../../sync/cadSessionTransport.ts";

export type { HlodLevel, PrototypeChunkMap, RoiInterfaceDigest, VirtualTreeNode };

/** Rows kept in the browser at once. The host still owns the rest of the tree. */
export const DEFAULT_VIRTUAL_TREE_PAGE_SIZE = 50;

/**
 * Search has no page cursor, only a limit. Hold at most this many hit ids and
 * page those ids locally. The assembly itself can be larger than this cap.
 */
const SEARCH_HIT_CAP = 10_000;

/** Browse pages stay small. Resolving a handful of search hits may read a wider slice. */
const RESOLVE_BATCH = 256;

/** A 1-based Fenwick tree over zero-based rows. O(N) to build, with all rows visible by default. */
export class FenwickVisibleTree {
  private readonly weights: Uint8Array;
  private readonly sums: Uint32Array;
  private readonly topBit: number;
  private count = 0;

  constructor(size: number, initialWeights?: readonly number[] | Uint8Array) {
    if (!Number.isInteger(size) || size < 0 || size > 0x7fffffff) {
      throw new RangeError("Invalid Fenwick tree size");
    }
    if (initialWeights && initialWeights.length !== size) {
      throw new RangeError("Initial weights must match the tree size");
    }
    this.weights = new Uint8Array(size);
    this.sums = new Uint32Array(size + 1);
    this.topBit = size === 0 ? 0 : 2 ** (31 - Math.clz32(size));
    for (let index = 1; index <= size; index += 1) {
      const weight = initialWeights === undefined ? 1 : initialWeights[index - 1];
      if (weight !== 0 && weight !== 1) throw new RangeError("Visibility weights must be 0 or 1");
      this.weights[index - 1] = weight;
      this.count += weight;
      this.sums[index] += weight;
      const parent = index + (index & -index);
      if (parent <= size) this.sums[parent] += this.sums[index];
    }
  }

  visibleCount(): number {
    return this.count;
  }

  getWeight(index: number): 0 | 1 {
    return this.weights[index] === 1 ? 1 : 0;
  }

  setVisible(index: number, visible: boolean): void {
    this.setWeight(index, visible ? 1 : 0);
  }

  setWeight(index: number, weight: 0 | 1): void {
    if (!Number.isInteger(index) || index < 0 || index >= this.weights.length) return;
    if (weight !== 0 && weight !== 1) throw new RangeError("Visibility weights must be 0 or 1");
    const delta = weight - this.weights[index];
    if (delta === 0) return;
    this.weights[index] = weight;
    this.count += delta;
    for (let slot = index + 1; slot < this.sums.length; slot += slot & -slot) {
      this.sums[slot] += delta;
    }
  }

  /** Inclusive prefix. An index beyond the last row gives the full visible count. */
  prefixSum(index: number): number {
    if (!Number.isInteger(index) || index < 0) return 0;
    let sum = 0;
    for (let slot = Math.min(index + 1, this.weights.length); slot > 0; slot -= slot & -slot) {
      sum += this.sums[slot];
    }
    return sum;
  }

  /** Binary lifting finds the first inclusive prefix greater than the zero-based rank. */
  nthVisibleIndex(rank: number): number {
    if (!Number.isInteger(rank) || rank < 0 || rank >= this.count) return -1;
    let slot = 0;
    for (let step = this.topBit; step > 0; step >>= 1) {
      const next = slot + step;
      if (next < this.sums.length && this.sums[next] <= rank) {
        rank -= this.sums[next];
        slot = next;
      }
    }
    return slot;
  }

  visibleRange(startRank: number, count: number): number[] {
    return collectVisibleRange(this, startRank, count);
  }
}

/**
 * Page-local forest. Input indices can be in any order. Visible ranks follow
 * depth-first order, with roots and siblings in input order, and return input indices.
 * A subtree occupies one interval. A range index applies its coverage in
 * O(log N) without updating each descendant's Fenwick weight.
 */
export class HierarchicalVisibleTree {
  private readonly parentIndex: Int32Array;
  private readonly childCount: Uint32Array;
  private readonly position: Uint32Array;
  private readonly subtreeEnd: Uint32Array;
  private readonly order: number[] = [];
  // Branch state is indexed independently from the descendant coverage below.
  private readonly collapsed: FenwickVisibleTree;
  private readonly leafBase: number;
  private readonly cover: Uint32Array;
  private readonly visible: Uint32Array;

  constructor(parentIndex: ArrayLike<number>) {
    const size = parentIndex.length;
    this.parentIndex = new Int32Array(size).fill(-1);
    this.childCount = new Uint32Array(size);
    this.position = new Uint32Array(size);
    this.subtreeEnd = new Uint32Array(size);
    this.collapsed = new FenwickVisibleTree(size, new Uint8Array(size));

    const children = Array.from({ length: size }, (): number[] => []);
    const roots: number[] = [];
    for (let index = 0; index < size; index += 1) {
      const parent = parentIndex[index];
      if (Number.isInteger(parent) && parent >= 0 && parent < size && parent !== index) {
        children[parent].push(index);
      } else {
        roots.push(index);
      }
    }

    // Iterative DFS also works for a chain as deep as the entire window.
    const pending = roots.reverse();
    while (pending.length > 0) {
      const index = pending.pop()!;
      this.position[index] = this.order.length;
      this.order.push(index);
      this.subtreeEnd[index] = this.order.length;
      const directChildren = children[index];
      this.childCount[index] = directChildren.length;
      for (let child = directChildren.length - 1; child >= 0; child -= 1) {
        this.parentIndex[directChildren[child]] = index;
        pending.push(directChildren[child]);
      }
    }
    for (let position = this.order.length - 1; position >= 0; position -= 1) {
      const index = this.order[position];
      const parent = this.parentIndex[index];
      if (parent >= 0) this.subtreeEnd[parent] = Math.max(this.subtreeEnd[parent], this.subtreeEnd[index]);
    }
    // Rows in a cyclic component stay independently visible.
    for (let index = 0; index < size; index += 1) {
      if (this.subtreeEnd[index] !== 0) continue;
      this.position[index] = this.order.length;
      this.order.push(index);
      this.subtreeEnd[index] = this.order.length;
    }

    this.leafBase = 2 ** Math.ceil(Math.log2(Math.max(1, size)));
    this.cover = new Uint32Array(2 * this.leafBase);
    this.visible = new Uint32Array(2 * this.leafBase);
    this.visible.fill(1, this.leafBase, this.leafBase + size);
    for (let slot = this.leafBase - 1; slot > 0; slot -= 1) {
      this.visible[slot] = this.visible[2 * slot] + this.visible[2 * slot + 1];
    }
  }

  visibleCount(): number {
    return this.visible[1];
  }

  hasChildren(index: number): boolean {
    return this.childCount[index] > 0;
  }

  isExpanded(index: number): boolean {
    return this.hasChildren(index) && this.collapsed.getWeight(index) === 0;
  }

  toggleNodeExpanded(index: number): boolean {
    if (!this.hasChildren(index)) return false;
    const collapsing = this.collapsed.getWeight(index) === 0;
    this.collapsed.setVisible(index, collapsing);
    this.updateCover(1, 0, this.leafBase, this.position[index] + 1, this.subtreeEnd[index], collapsing ? 1 : -1);
    return true;
  }

  /** Expand only the ancestors of a picked row, in O(depth + toggled ancestors × log N). */
  revealNode(index: number): boolean {
    if (this.collapsed.visibleCount() === 0) return false;
    let changed = false;
    for (let parent = this.parentIndex[index]; parent >= 0; parent = this.parentIndex[parent]) {
      if (this.collapsed.getWeight(parent) === 0) continue;
      this.toggleNodeExpanded(parent);
      changed = true;
    }
    return changed;
  }

  nthVisibleIndex(rank: number): number {
    if (!Number.isInteger(rank) || rank < 0 || rank >= this.visibleCount()) return -1;
    let slot = 1;
    while (slot < this.leafBase) {
      slot *= 2;
      const leftCount = this.visible[slot];
      if (rank >= leftCount) {
        rank -= leftCount;
        slot += 1;
      }
    }
    return this.order[slot - this.leafBase];
  }

  visibleRange(startRank: number, count: number): number[] {
    return collectVisibleRange(this, startRank, count);
  }

  private updateCover(slot: number, start: number, end: number, from: number, to: number, delta: number): void {
    if (from <= start && end <= to) {
      this.cover[slot] += delta;
    } else {
      const middle = (start + end) / 2;
      if (from < middle) this.updateCover(2 * slot, start, middle, from, to, delta);
      if (to > middle) this.updateCover(2 * slot + 1, middle, end, from, to, delta);
    }
    // Keep the children's counts while a wider collapse covers this interval.
    // Removing that cover then reveals only rows without their own collapse cover.
    this.visible[slot] = this.cover[slot] > 0 ? 0 : slot >= this.leafBase
      ? 1
      : this.visible[2 * slot] + this.visible[2 * slot + 1];
  }
}

function collectVisibleRange(
  tree: { visibleCount(): number; nthVisibleIndex(rank: number): number },
  startRank: number,
  count: number,
): number[] {
  if (!Number.isSafeInteger(startRank) || startRank < 0 || !Number.isSafeInteger(count) || count <= 0) return [];
  const end = startRank + Math.min(count, tree.visibleCount() - startRank);
  const indices: number[] = [];
  for (let rank = startRank; rank < end; rank += 1) indices.push(tree.nthVisibleIndex(rank));
  return indices;
}

/** Search hits are independent rows. Browse links only connect rows in the loaded window. */
export function createBrowseWindowHierarchy(
  nodes: readonly VirtualTreeNode[],
  searchQuery: string,
): HierarchicalVisibleTree | null {
  if (searchQuery || nodes.length < 2) return null;
  const indicesById = new Map(nodes.map((node, index) => [node.instance_id, index]));
  const parents = nodes.map((node) => node.parent_id === null ? -1 : indicesById.get(node.parent_id) ?? -1);
  return parents.some((parent, index) => parent >= 0 && parent !== index) ? new HierarchicalVisibleTree(parents) : null;
}

export interface VirtualTreeState {
  readonly sessionId: string;
  readonly offset: number;
  readonly limit: number;
  readonly totalCount: number;
  readonly nodes: readonly VirtualTreeNode[];
  readonly prototypeChunks: PrototypeChunkMap;
  readonly searchQuery: string;
  readonly loading: boolean;
  readonly error: string | null;
  readonly selectedInstanceId: number | null;
  readonly hlodLevel: HlodLevel;
  readonly latestDigest: RoiInterfaceDigest | null;
}

export interface VirtualTreePageBounds {
  readonly pageIndex: number;
  readonly pageCount: number;
  readonly hasPrev: boolean;
  readonly hasNext: boolean;
}

/** `hlod2` is the coarse tier the host paints first for a large assembly. */
export function createInitialVirtualTreeState(sessionId: string, pageSize?: number): VirtualTreeState {
  return {
    sessionId,
    offset: 0,
    limit: normalizePageSize(pageSize),
    totalCount: 0,
    nodes: [],
    prototypeChunks: {},
    searchQuery: "",
    loading: false,
    error: null,
    selectedInstanceId: null,
    hlodLevel: "hlod2",
    latestDigest: null,
  };
}

/**
 * Load one browse page, or the next page of the active search.
 * A transport failure keeps the previous rows. The returned state is always safe to render.
 */
export async function loadVirtualTreePage(
  transport: CadSessionTransport,
  state: VirtualTreeState,
  offset: number,
): Promise<VirtualTreeState> {
  const safeOffset = normalizeOffset(offset);
  if (safeOffset === null) {
    return { ...state, loading: false, error: "offset must be a non-negative integer" };
  }
  const query = state.searchQuery.trim();
  try {
    if (query) return await loadSearchPage(transport, state, query, safeOffset);
    return await loadBrowsePage(transport, state, safeOffset);
  } catch (err) {
    return { ...state, loading: false, error: errorText(err) };
  }
}

/**
 * Search the host index. An empty query leaves search mode and reloads the first browse page.
 * Hit ids come back from the host; this function then resolves only the visible page into rows.
 */
export async function searchVirtualTree(
  transport: CadSessionTransport,
  state: VirtualTreeState,
  query: string,
): Promise<VirtualTreeState> {
  const trimmed = query.trim();
  if (!trimmed) {
    return loadVirtualTreePage(transport, { ...state, searchQuery: "" }, 0);
  }
  try {
    return await loadSearchPage(transport, state, trimmed, 0);
  } catch (err) {
    return { ...state, loading: false, error: errorText(err) };
  }
}

/** Host rows and HLOD meshes share the same decimal component ID. */
export function componentIdFromAssemblyInstanceId(instanceId: number): string {
  return String(instanceId);
}

/** KCL component IDs are opaque strings; only canonical decimal IDs address host rows. */
export function assemblyInstanceIdFromComponentId(componentId: string | null | undefined): number | null {
  if (componentId == null || !/^(?:0|[1-9]\d*)$/.test(componentId)) return null;
  const instanceId = Number(componentId);
  return Number.isSafeInteger(instanceId) ? instanceId : null;
}

/** A digest belongs only to the row for which it was requested. */
export function selectVirtualTreeInstance(state: VirtualTreeState, instanceId: number | null): VirtualTreeState {
  if (state.selectedInstanceId === instanceId) return state;
  return { ...state, selectedInstanceId: instanceId, latestDigest: null };
}

/** Reveal a picked instance without retaining the host's full tree in the browser. */
export async function revealVirtualTreeInstance(
  transport: Pick<CadSessionTransport, "fetchTreeSlice">,
  state: VirtualTreeState,
  instanceId: number,
  isCurrent = () => true,
): Promise<VirtualTreeState> {
  const selected = {
    ...selectVirtualTreeInstance(state, instanceId),
    loading: false,
    error: null,
  };
  if (state.nodes.some((node) => node.instance_id === instanceId)) return selected;

  try {
    // IDs are not necessarily dense or ordered by browse offset.
    let offset = 0;
    let mergedChunks = selected.prototypeChunks;
    while (isCurrent()) {
      const page = await transport.fetchTreeSlice(state.sessionId, offset, Math.max(state.limit, RESOLVE_BATCH));
      if (!isCurrent()) break;
      mergedChunks = mergePrototypeChunks(mergedChunks, page.prototype_chunks);
      const index = page.nodes.findIndex((node) => node.instance_id === instanceId);
      if (index >= 0) {
        const start = Math.floor((page.offset + index) / state.limit) * state.limit;
        const end = Math.min(start + state.limit, page.total_count);
        if (start >= page.offset && end <= page.offset + page.nodes.length) {
          return browseWindow(
            { ...selected, prototypeChunks: mergedChunks },
            start,
            page.total_count,
            page.nodes.slice(start - page.offset, end - page.offset),
            page.prototype_chunks,
          );
        }
        return await loadBrowsePage(
          transport,
          { ...selected, totalCount: page.total_count, prototypeChunks: mergedChunks },
          start,
        );
      }
      const next = page.offset + page.nodes.length;
      if (page.nodes.length === 0 || next <= offset || next >= page.total_count) break;
      offset = next;
    }
    // An off-page lookup can supersede the very first load on mount.
    return isCurrent() && state.loading && state.totalCount === 0 && !state.searchQuery
      ? await loadBrowsePage(transport, { ...selected, prototypeChunks: mergedChunks }, 0)
      : { ...selected, prototypeChunks: mergedChunks };
  } catch (err) {
    return { ...selected, error: errorText(err) };
  }
}

/**
 * Ask the host for the interface digest of the selected row.
 * The ROI is that row's `bbox_min_mm` / `bbox_max_mm`. A missing row or a failed
 * request updates `error` and leaves the current page in place.
 */
export async function inspectSelectionRoiDigest(
  transport: CadSessionTransport,
  state: VirtualTreeState,
  instanceId: number,
): Promise<VirtualTreeState> {
  if (!Number.isSafeInteger(instanceId) || instanceId < 0) {
    return { ...state, loading: false, error: "instanceId must be a non-negative integer" };
  }
  const selected = selectVirtualTreeInstance(state, instanceId);
  const node = selected.nodes.find((item) => item.instance_id === instanceId);
  if (!node) {
    return {
      ...selected,
      loading: false,
      error: `Instance ${instanceId} is not on the current page`,
    };
  }
  const roiMin: readonly [number, number, number] = [node.bbox_min_mm[0], node.bbox_min_mm[1], node.bbox_min_mm[2]];
  const roiMax: readonly [number, number, number] = [node.bbox_max_mm[0], node.bbox_max_mm[1], node.bbox_max_mm[2]];
  try {
    const latestDigest = await transport.fetchInterfaceDigest(state.sessionId, roiMin, roiMax);
    return {
      ...selected,
      latestDigest,
      loading: false,
      error: null,
    };
  } catch (err) {
    return {
      ...selected,
      loading: false,
      error: errorText(err),
    };
  }
}

/** Path from the parent instance to this row. A root has no parent segment. */
export function formatAssemblyBreadcrumb(node: VirtualTreeNode): string {
  const name = node.name.trim();
  const part = node.part_number.trim();
  const label = name || part || `#${node.instance_id}`;
  if (node.parent_id === null) return label;
  return `#${node.parent_id} / ${label}`;
}

/**
 * Page controls for a window that may be empty, partial, or past the last row.
 * Non-integers and negatives collapse to an empty page so the buttons stay deterministic.
 */
export function computePageBounds(offset: number, limit: number, totalCount: number): VirtualTreePageBounds {
  const safeLimit = Number.isSafeInteger(limit) && limit > 0 ? limit : 1;
  const safeTotal = Number.isSafeInteger(totalCount) && totalCount > 0 ? totalCount : 0;
  const safeOffset = Number.isSafeInteger(offset) && offset > 0 ? offset : 0;
  if (safeTotal === 0) {
    return { pageIndex: 0, pageCount: 0, hasPrev: false, hasNext: false };
  }
  const pageCount = Math.ceil(safeTotal / safeLimit);
  const pageIndex = Math.min(Math.floor(safeOffset / safeLimit), pageCount - 1);
  return {
    pageIndex,
    pageCount,
    hasPrev: safeOffset > 0,
    hasNext: safeOffset + safeLimit < safeTotal,
  };
}

async function loadBrowsePage(
  transport: Pick<CadSessionTransport, "fetchTreeSlice">,
  state: VirtualTreeState,
  offset: number,
): Promise<VirtualTreeState> {
  const start = clampBrowseOffset(offset, state.limit, state.totalCount);
  const page = await transport.fetchTreeSlice(state.sessionId, start, state.limit);
  return browseWindow(state, page.offset, page.total_count, page.nodes, page.prototype_chunks);
}

function browseWindow(
  state: VirtualTreeState,
  offset: number,
  totalCount: number,
  nodes: readonly VirtualTreeNode[],
  prototypeChunks?: PrototypeChunkMap,
): VirtualTreeState {
  return {
    ...state,
    offset,
    totalCount,
    nodes: nodes.slice(0, state.limit).map(copyNode),
    prototypeChunks: mergePrototypeChunks(state.prototypeChunks, prototypeChunks),
    searchQuery: "",
    loading: false,
    error: null,
  };
}

async function loadSearchPage(
  transport: CadSessionTransport,
  state: VirtualTreeState,
  query: string,
  offset: number,
): Promise<VirtualTreeState> {
  const ids = uniqueIds(await transport.searchAssemblyTree(state.sessionId, query, SEARCH_HIT_CAP)).slice(0, SEARCH_HIT_CAP);
  const window = sliceHitPage(ids, offset, state.limit);
  const resolved = window.ids.length === 0
    ? { nodes: [], prototypeChunks: state.prototypeChunks }
    : await resolveNodes(transport, state.sessionId, window.ids, state.limit, state.prototypeChunks);
  return {
    ...state,
    offset: window.offset,
    limit: state.limit,
    totalCount: ids.length,
    nodes: resolved.nodes,
    prototypeChunks: resolved.prototypeChunks,
    searchQuery: query,
    loading: false,
    error: null,
  };
}

/**
 * The host search returns ids, not rows. Walk browse slices until every id on
 * this page is found. Stop early so a hit on the first screen does not pull the rest of the tree.
 */
async function resolveNodes(
  transport: CadSessionTransport,
  sessionId: string,
  ids: readonly number[],
  pageSize: number,
  initialPrototypeChunks: PrototypeChunkMap = {},
): Promise<{ readonly nodes: VirtualTreeNode[]; readonly prototypeChunks: PrototypeChunkMap }> {
  const wanted = new Set(ids);
  const found = new Map<number, VirtualTreeNode>();
  let prototypeChunks = initialPrototypeChunks;
  const batch = Math.max(pageSize, RESOLVE_BATCH);
  let offset = 0;
  let total = Number.POSITIVE_INFINITY;
  while (found.size < wanted.size && offset < total) {
    const page = await transport.fetchTreeSlice(sessionId, offset, batch);
    prototypeChunks = mergePrototypeChunks(prototypeChunks, page.prototype_chunks);
    total = page.total_count;
    for (const node of page.nodes) {
      if (wanted.has(node.instance_id) && !found.has(node.instance_id)) {
        found.set(node.instance_id, copyNode(node));
      }
    }
    if (page.nodes.length === 0) break;
    const next = page.offset + page.nodes.length;
    if (next <= offset) break;
    offset = next;
  }
  const ordered: VirtualTreeNode[] = [];
  for (const id of ids) {
    const node = found.get(id);
    if (node) ordered.push(node);
  }
  return { nodes: ordered, prototypeChunks };
}

function sliceHitPage(
  ids: readonly number[],
  offset: number,
  limit: number,
): { readonly offset: number; readonly ids: readonly number[] } {
  if (ids.length === 0) return { offset: 0, ids: [] };
  const safeLimit = limit > 0 ? limit : 1;
  const last = Math.floor((ids.length - 1) / safeLimit) * safeLimit;
  const start = offset > last ? last : offset;
  return { offset: start, ids: ids.slice(start, start + safeLimit) };
}

function clampBrowseOffset(offset: number, limit: number, totalCount: number): number {
  if (totalCount <= 0 || offset < totalCount) return offset;
  const safeLimit = limit > 0 ? limit : 1;
  return Math.floor((totalCount - 1) / safeLimit) * safeLimit;
}

function uniqueIds(ids: readonly number[]): number[] {
  const seen = new Set<number>();
  const unique: number[] = [];
  for (const id of ids) {
    if (!Number.isSafeInteger(id) || id < 0 || seen.has(id)) continue;
    seen.add(id);
    unique.push(id);
  }
  return unique;
}

function mergePrototypeChunks(
  existing: PrototypeChunkMap,
  incoming?: PrototypeChunkMap,
): PrototypeChunkMap {
  if (!incoming) return existing;
  const entries = Object.entries(incoming);
  if (entries.length === 0) return existing;
  const merged: Record<string, PrototypeChunkMap[string]> = { ...existing };
  for (const [protoKey, entry] of entries) {
    merged[protoKey] = {
      ...(merged[protoKey] ?? {}),
      ...entry,
    };
  }
  return merged;
}

function copyNode(node: VirtualTreeNode): VirtualTreeNode {
  return {
    instance_id: node.instance_id,
    parent_id: node.parent_id,
    prototype_id: node.prototype_id,
    name: node.name,
    part_number: node.part_number,
    bbox_min_mm: [node.bbox_min_mm[0], node.bbox_min_mm[1], node.bbox_min_mm[2]],
    bbox_max_mm: [node.bbox_max_mm[0], node.bbox_max_mm[1], node.bbox_max_mm[2]],
    frozen_lightweight: node.frozen_lightweight,
    ...(node.origin_mm !== undefined ? { origin_mm: [node.origin_mm[0], node.origin_mm[1], node.origin_mm[2]] as const } : {}),
    ...(node.rotation_deg !== undefined
      ? { rotation_deg: [node.rotation_deg[0], node.rotation_deg[1], node.rotation_deg[2]] as const }
      : {}),
    ...(node.placeholder_envelope !== undefined ? { placeholder_envelope: node.placeholder_envelope } : {}),
    ...(node.placeholder_note !== undefined ? { placeholder_note: node.placeholder_note } : {}),
  };
}

function normalizePageSize(pageSize: number | undefined): number {
  if (pageSize === undefined) return DEFAULT_VIRTUAL_TREE_PAGE_SIZE;
  if (!Number.isSafeInteger(pageSize) || pageSize < 1) return DEFAULT_VIRTUAL_TREE_PAGE_SIZE;
  return pageSize;
}

function normalizeOffset(offset: number): number | null {
  if (!Number.isSafeInteger(offset) || offset < 0) return null;
  return offset;
}

function errorText(err: unknown): string {
  if (err instanceof Error && err.message.trim()) return err.message;
  if (typeof err === "string" && err.trim()) return err.trim();
  return "Assembly tree request failed";
}
