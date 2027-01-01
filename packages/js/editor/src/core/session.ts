import { Listeners } from "./notify.js";
import type { Project } from "alpha2/project";
import type { AppliedEdit, EditReport, EditRequest } from "alpha2/apply-edit";
import type { ExtractResult } from "alpha2/extractor";
import {
  shiftClip,
  shiftTransition,
  withClipIds,
  withTransitionClipIds,
} from "alpha2/edit";
import { compositionTree } from "./compositions.js";
import { inheritDocumentIndex } from "./document-index.js";
import {
  compileEditorDocument,
  createEmptyDocument,
  validateDocument,
  withInstanceIds,
  canonicalDocument,
  indexDocument,
  EditorError,
} from "./document.js";
import type { EditorDocument, Result } from "./document.js";
import { executeCommand, executeEditResult } from "./commands.js";
import { frozenValid, owned } from "./validated.js";
import { sameJson } from "./sameness.js";
import type { Command } from "./commands.js";
/** An immutable view of an {@link EditorSession}; a new object after every change. */
export interface EditorSnapshot {
  /** The committed document. */
  readonly document: EditorDocument;
  /**
   * Views and preview use the active gesture's valid candidate, or `document`. History, export and
   * `canExecute` use only the committed `document`.
   */
  readonly draft: EditorDocument;
  /** Selected clip ids; ids of clips the document no longer has are dropped. */
  readonly selection: readonly string[];
  /** Increases with every change of the committed document (commit, undo, redo, open). */
  readonly revision: number;
  /** Increases when the document is replaced wholesale ({@link EditorSession.open}) or disposed. */
  readonly generation: number;
  readonly canUndo: boolean;
  readonly canRedo: boolean;
  /** The label of the step `undo` would take back, when it was applied with one. */
  readonly undoLabel: string | undefined;
  /** The label of the step `redo` would apply again, when it was applied with one. */
  readonly redoLabel: string | undefined;
}
/**
 * Which committed document an edit operation was computed from ({@link EditorSession.editProject}).
 * It pins that document object, so any later commit, data included, makes it stale.
 */
export interface EditRead {
  readonly document: EditorDocument;
}
/**
 * The timeline an extraction read ({@link EditorSession.extractionProject}). It holds the
 * projection's JSON without data sets and the names of the project, its tracks and buses, so data
 * applied and names changed in between do not make it stale.
 */
export interface ExtractionRead {
  /** {@link EditorSession.generation} at the read. */
  readonly generation: number;
  readonly timeline: string;
}
/** How {@link EditorSession.applyEdit} applies a result. */
export interface ApplyEditOptions {
  /** From the `editProject()` the result was computed from. */
  readonly read: EditRead;
  /** The operation that made the result; its `op` is the default history label. */
  readonly request: EditRequest;
  /** Commands run on the edited document in the same undo step, such as a `data.remove`. */
  readonly then?: readonly Command[];
  /** The history label of the step. */
  readonly label?: string;
}
/**
 * Holds an editor document with undo history, selection, clipboard and pointer gestures. Every
 * document it holds is frozen; edits produce new documents through {@link Command}s. Methods other
 * than `cancelGesture` and `dispose` throw an `EditorError` (`disposed`) after disposal.
 */
export class EditorSession {
  #document: EditorDocument;
  #selection: readonly string[] = Object.freeze([]);
  #undo: EditorDocument[] = [];
  #redo: EditorDocument[] = [];
  #revision = 0;
  #generation = 0;
  #disposed = false;
  #listeners = new Listeners();
  #snapshot: EditorSnapshot;
  #cancelGesture: (() => void) | null = null;
  #draft: EditorDocument | null = null;
  #clipboard: Omit<Extract<Command, { type: "clips.insert" }>, "type"> = {
    clips: [],
  };
  /**
   * @param document The initial document, copied; an empty document by default. Throws an
   *   `EditorError` when it does not validate.
   * @param historyLimit The most undo steps kept. Defaults to 120.
   * @param historyByteLimit Bytes the undo history may hold beyond the document, counting each
   *   step's serialized parts not shared with the next document; oldest steps drop first. Defaults
   *   to 64 MiB.
   * @throws RangeError when a limit is not a non-negative safe integer.
   */
  constructor(
    document = createEmptyDocument(),
    readonly historyLimit = 120,
    readonly historyByteLimit = 64 * 1024 * 1024,
  ) {
    if (
      !Number.isSafeInteger(historyLimit) ||
      historyLimit < 0 ||
      !Number.isSafeInteger(historyByteLimit) ||
      historyByteLimit < 0
    )
      throw new RangeError("Invalid history budget");
    document = withInstanceIds(canonicalDocument(document));
    validateDocument(document);
    this.#document = frozenValid(owned(document));
    this.#snapshot = this.#read();
  }
  get document() {
    return this.#document;
  }
  get draft() {
    return this.#draft ?? this.#document;
  }
  get revision() {
    return this.#revision;
  }
  get generation() {
    return this.#generation;
  }
  get disposed() {
    return this.#disposed;
  }
  /**
   * Every document the session can still show or return to (undo history, document, gesture draft,
   * redo history). A host may release anything these do not refer to.
   */
  reachableDocuments(): readonly EditorDocument[] {
    return [
      ...this.#undo,
      this.#document,
      ...(this.#draft ? [this.#draft] : []),
      ...this.#redo,
    ];
  }
  /** The current snapshot, the same object until the next change (for `useSyncExternalStore`). */
  getSnapshot = (): EditorSnapshot => this.#snapshot;
  /**
   * Calls `listener` after every change, once for each subscription. Returns the function that ends
   * this subscription.
   */
  subscribe = (listener: () => void): (() => void) => {
    return this.#listeners.add(listener);
  };
  /**
   * Calls `listener` with `selector`'s result whenever it changes by `equal` (`Object.is` by
   * default). Returns the unsubscribe function.
   */
  subscribeSelector<T>(
    selector: (snapshot: EditorSnapshot) => T,
    listener: (value: T) => void,
    equal: (a: T, b: T) => boolean = Object.is,
  ): () => void {
    let previous = selector(this.#snapshot);
    return this.subscribe(() => {
      const next = selector(this.#snapshot);
      if (!equal(previous, next)) {
        previous = next;
        listener(next);
      }
    });
  }
  #read(): EditorSnapshot {
    return Object.freeze({
      document: this.#document,
      draft: this.#draft ?? this.#document,
      selection: this.#selection,
      revision: this.#revision,
      generation: this.#generation,
      canUndo: this.#undo.length > 0,
      canRedo: this.#redo.length > 0,
      undoLabel: this.#undo.length
        ? this.#labels.get(this.#document)
        : undefined,
      redoLabel: this.#redo.length
        ? this.#labels.get(this.#redo[this.#redo.length - 1])
        : undefined,
    });
  }
  #emit() {
    this.#snapshot = this.#read();
    this.#listeners.notify();
  }
  #active() {
    if (this.#disposed)
      throw new EditorError("disposed", "Session is disposed", "session");
  }
  /** Each undo step's {@link stepBytes}, with the document after it they were counted against. */
  #stepSizes = new WeakMap<
    EditorDocument,
    { next: EditorDocument; bytes: number }
  >();
  /** Drops the oldest undo steps past the budget; `next` is the document after the newest step. */
  #trimHistory(next: EditorDocument) {
    const size = (index: number) => {
      const step = this.#undo[index];
      const after = this.#undo[index + 1] ?? next;
      let known = this.#stepSizes.get(step);
      if (known?.next !== after) {
        known = { next: after, bytes: stepBytes(step, after) };
        this.#stepSizes.set(step, known);
      }
      return known.bytes;
    };
    let bytes = 0;
    for (let index = 0; index < this.#undo.length; index++)
      bytes += size(index);
    while (
      this.#undo.length &&
      (this.#undo.length > this.historyLimit || bytes > this.historyByteLimit)
    ) {
      bytes -= size(0);
      this.#undo.shift();
    }
  }
  /** History labels, by the document the labelled step made. */
  #labels = new WeakMap<EditorDocument, string>();
  #commit(document: EditorDocument, label?: string) {
    if (label !== undefined) this.#labels.set(document, label);
    inheritDocumentIndex(this.#document, document);
    this.#undo.push(this.#document);
    this.#trimHistory(document);
    this.#redo = [];
    // Already passed a dispatch's checks.
    this.#document = frozenValid(document);
    this.#revision++;
    this.#prune();
    this.#emit();
  }
  #prune() {
    const index = indexDocument(this.#document);
    const kept = this.#selection.filter((id) => index.clips.has(id));
    if (kept.length !== this.#selection.length)
      this.#selection = Object.freeze(kept);
  }
  /** The document `command` would produce from the committed one, or why it is refused. */
  canExecute(command: Command): Result<EditorDocument> {
    this.#active();
    return executeCommand(this.#document, command);
  }
  /**
   * Runs `command` on the committed document and commits the result as one undo step, cancelling an
   * active gesture first. A refusal is returned, not thrown, and leaves the session unchanged. A
   * command whose result serializes like the committed document leaves it unchanged too (history,
   * redo and `revision` included) and returns the committed document.
   */
  dispatch(command: Command): Result<EditorDocument> {
    this.#active();
    this.#cancelGesture?.();
    const result = this.canExecute(command);
    if (!result.ok) return result;
    if (sameJson(result.value, this.#document))
      return { ok: true, value: this.#document };
    this.#commit(result.value);
    return result;
  }
  /**
   * The committed project, for the runtime to compute an edit operation from (`client.edit` in
   * `@alpha2-sh/node`, `applyEdit` from `alpha2/apply-edit`), and the read that pins it for
   * {@link applyEdit}. The project is the stored one, disabled tracks included.
   */
  editProject(): { readonly project: Project; readonly read: EditRead } {
    this.#active();
    const document = this.#document;
    return { project: document.project, read: Object.freeze({ document }) };
  }
  /**
   * Commits an edit operation's result (`AppliedEdit`) as one undo step, with `then` run on the
   * edited document in the same step, cancelling an active gesture first. Returns the document and
   * the operation's report. An edit whose result serializes like the committed document leaves the
   * session unchanged (history, redo and `revision` included) and returns the committed document,
   * as {@link dispatch} does.
   *
   * Refusals leave the session unchanged. They are `invalid_command` without `read`, `stale_edit`
   * when the committed document is no longer the one `read` pinned (compute again from a new
   * `editProject()`), and those of `executeEditResult` (`locked`, `sync_conflict` for a marker in
   * a range a timeline ripple removes, `invalid_result`, a refused `then` command).
   */
  applyEdit(
    applied: AppliedEdit,
    options: ApplyEditOptions,
  ): Result<{
    readonly document: EditorDocument;
    readonly report: EditReport;
  }> {
    this.#active();
    this.#cancelGesture?.();
    if (!options?.read)
      return refused(
        "invalid_command",
        "applyEdit needs the read of the editProject() the result was computed from",
      );
    if (options.read.document !== this.#document)
      return refused(
        "stale_edit",
        "The document changed after the edit was computed; compute it again",
      );
    const result = executeEditResult(this.#document, applied, {
      request: options.request,
      ...(options.then === undefined ? {} : { then: options.then }),
    });
    if (!result.ok) return result;
    if (sameJson(result.value, this.#document))
      return {
        ok: true,
        value: { document: this.#document, report: applied.report },
      };
    this.#commit(result.value, options.label ?? options.request.op);
    return {
      ok: true,
      value: { document: result.value, report: applied.report },
    };
  }
  /**
   * The project an extraction reads (what the engine renders of the committed document) and the
   * read {@link applyExtraction} checks a timeline-anchored result against.
   */
  extractionProject(): {
    readonly project: Project;
    readonly read: ExtractionRead;
  } {
    this.#active();
    const { project } = compileEditorDocument(this.#document);
    return {
      project,
      read: Object.freeze({
        generation: this.#generation,
        timeline: extractedTimeline(project),
      }),
    };
  }
  /**
   * Puts an extraction's data sets in the document as one undo step (a `data.put` for each,
   * replacing sets with their ids), cancelling an active gesture first. Returns the document,
   * unchanged (and no step added) for a result without sets or with sets equal to the ones held.
   *
   * Refusals leave the session unchanged. They are `missing_asset` for a source-anchored set
   * whose source is gone, `invalid_command` for a timeline-anchored set without `read`,
   * `stale_extraction` when another document was opened since `read` or, for a timeline-anchored
   * set, the timeline changed (data put and names changed in between do not count), and those of
   * `data.put`.
   */
  applyExtraction(
    result: ExtractResult,
    options: { readonly read?: ExtractionRead; readonly label?: string } = {},
  ): Result<EditorDocument> {
    this.#active();
    this.#cancelGesture?.();
    const sets = result.dataSets;
    if (!sets.length) return { ok: true, value: this.#document };
    if (options.read && options.read.generation !== this.#generation)
      return refused(
        "stale_extraction",
        "Another document was opened after the extraction read its own",
        "extract",
      );
    const sources = new Set(this.#document.project.sources.map((s) => s.id));
    const lost = sets.find(
      (set) =>
        set.anchor.type === "source" && !sources.has(set.anchor.source_id),
    );
    if (lost?.anchor.type === "source")
      return refused(
        "missing_asset",
        `Source ${lost.anchor.source_id} was removed after the extraction read it`,
        "extract",
        lost.anchor.source_id,
      );
    if (sets.some((set) => set.anchor.type === "timeline")) {
      if (!options.read)
        return refused(
          "invalid_command",
          "A timeline-anchored result needs the read of the extractionProject() it came from",
          "extract",
        );
      const now = extractedTimeline(
        compileEditorDocument(this.#document).project,
      );
      if (now !== options.read.timeline)
        return refused(
          "stale_extraction",
          "The timeline changed after the extraction read it; run it again",
          "extract",
        );
    }
    const applied = executeCommand(this.#document, {
      type: "transaction",
      commands: sets.map((dataSet) => ({ type: "data.put", dataSet })),
    });
    if (!applied.ok) return applied;
    if (sameJson(applied.value, this.#document))
      return { ok: true, value: this.#document };
    this.#commit(applied.value, options.label ?? "extract");
    return applied;
  }
  /**
   * Replaces the document, clearing history, selection and clipboard and increasing `generation`.
   * Throws an `EditorError` when `document` does not validate, leaving the session unchanged.
   *
   * A browser bridge keeps the files it holds for assets that `document` has under the same id,
   * `contentRevision` and `content_sha256`. Every other asset is offline until it is relinked,
   * also one without that hash and an SVG or Lottie document that refers to other files.
   */
  open(document: EditorDocument): void {
    this.#active();
    document = withInstanceIds(canonicalDocument(document));
    validateDocument(document);
    const next = frozenValid(owned(document));
    this.#cancelGesture?.();
    this.#document = next;
    this.#undo = [];
    this.#redo = [];
    this.#selection = Object.freeze([]);
    this.#clipboard = { clips: [] };
    this.#generation++;
    this.#revision++;
    this.#emit();
  }
  /** Steps back one committed change. Returns `false` when there is none. */
  undo(): boolean {
    this.#active();
    this.#cancelGesture?.();
    const previous = this.#undo.pop();
    if (!previous) return false;
    this.#redo.push(this.#document);
    this.#document = previous;
    this.#revision++;
    this.#prune();
    this.#emit();
    return true;
  }
  /** Reapplies the last undone change. Returns `false` when there is none. */
  redo(): boolean {
    this.#active();
    this.#cancelGesture?.();
    const next = this.#redo.pop();
    if (!next) return false;
    this.#undo.push(this.#document);
    this.#document = next;
    this.#revision++;
    this.#prune();
    this.#emit();
    return true;
  }
  /**
   * Forgets the undo and redo history and keeps everything else (document, `revision`,
   * `generation`, selection, clipboard, active gesture). For host changes the user should not step
   * back through, such as relinking restored media, without {@link open}'s new generation.
   */
  clearHistory(): void {
    this.#active();
    if (!this.#undo.length && !this.#redo.length) return;
    this.#undo = [];
    this.#redo = [];
    this.#emit();
  }
  /**
   * Selects the clips `ids` names, dropping unknown ids and duplicates. Setting the same selection
   * again notifies no one, since a marquee calls this on every pointer move.
   */
  select(ids: readonly string[]): void {
    this.#active();
    const index = indexDocument(this.#document);
    const next = [...new Set(ids)].filter((id) => index.clips.has(id));
    if (
      next.length === this.#selection.length &&
      next.every((id, i) => id === this.#selection[i])
    )
      return;
    this.#selection = Object.freeze(next);
    this.#emit();
  }
  /** The committed document's tracks and clips by id. */
  query() {
    return indexDocument(this.#document);
  }
  /**
   * Copies the clips `ids` names (the selection by default) to the session's clipboard, with their
   * names, the transitions between them, and the compositions they draw with their node positions
   * and names. Unknown and repeated ids are skipped.
   */
  copy(ids: readonly string[] = this.#selection): void {
    this.#active();
    const { project, metadata } = this.#document;
    const { clips: known } = this.query();
    const copied = new Set(ids.filter((id) => known.has(id)));
    const clips = [...copied].map((id) => {
      const { clip, trackId } = known.get(id)!;
      const name = metadata.clips[id]?.name;
      const compositions = clip.composition
        ? compositionTree(project, clip.composition.id)
        : [];
      return {
        clip,
        trackId,
        ...(name ? { name } : {}),
        ...(compositions.length ? { compositions } : {}),
      };
    });
    const transitions = project.timeline.tracks.flatMap((track) =>
      (track.transitions ?? [])
        .filter((t) => copied.has(t.from_clip) && copied.has(t.to_clip))
        .map((transition) => ({ trackId: track.id, transition })),
    );
    const drawn = new Set(
      clips.flatMap(({ compositions }) => compositions ?? []).map((c) => c.id),
    );
    const ofDrawn = <T>(all: Readonly<Record<string, T>> = {}) =>
      Object.fromEntries(Object.entries(all).filter(([id]) => drawn.has(id)));
    this.#clipboard = {
      clips,
      transitions,
      graphs: {
        layout: ofDrawn(metadata.graphLayout),
        names: ofDrawn(metadata.graphNames),
      },
    };
  }
  /**
   * Inserts the clipboard's clips on their original tracks as one undo step, the earliest at tick
   * `at` and the rest at their offsets from it. New clip ids come from `idFactory`, called once per
   * clip in the order copied. A clip copied together with its matte is matted by the pasted matte,
   * and bindings that read through a copied clip read through the pasted one (`withClipIds`). With
   * nothing copied it returns the document unchanged.
   */
  paste(
    at: number,
    idFactory: () => string = () => crypto.randomUUID(),
  ): Result<EditorDocument> {
    this.#active();
    const { clips, transitions = [], graphs } = this.#clipboard;
    if (!clips.length) return { ok: true, value: this.#document };
    const delta =
      at -
      clips.reduce(
        (first, { clip }) => Math.min(first, clip.timeline_range.start),
        Infinity,
      );
    const newIds = new Map(clips.map(({ clip }) => [clip.id, idFactory()]));
    return this.dispatch({
      type: "clips.insert",
      clips: clips.map((entry) => ({
        ...entry,
        clip: shiftClip(withClipIds(entry.clip, newIds), delta),
      })),
      transitions: transitions.map(({ trackId, transition }) => ({
        trackId,
        transition: shiftTransition(
          withTransitionClipIds(transition, newIds),
          delta,
        ),
      })),
      ...(graphs ? { graphs } : {}),
    });
  }
  /**
   * Cancels the active gesture, discarding its draft, and returns whether one was active. Call it
   * before tearing down the view a gesture belongs to.
   */
  cancelGesture(): boolean {
    const cancel = this.#cancelGesture;
    if (!cancel) return false;
    cancel();
    return true;
  }
  /**
   * Starts a pointer gesture, cancelling an active one. Each `update` runs a command on the
   * gesture's starting document and, when valid, shows the result as the snapshot's `draft` without
   * touching history. `commit` validates the last candidate fully and commits it as one undo step,
   * returning whether anything was committed (nothing is when the candidate serializes like the
   * starting document); `cancel` discards it. A commit, cancel, dispatch, undo, redo, open, dispose
   * or new `beginGesture` ends the gesture, after which `update` returns `stale_gesture`.
   */
  beginGesture() {
    this.#active();
    this.#cancelGesture?.();
    const base = this.#document;
    let candidate = base;
    let active = true;
    const end = (): boolean => {
      active = false;
      candidate = base;
      if (this.#cancelGesture === cancel) this.#cancelGesture = null;
      const hadDraft = this.#draft !== null;
      this.#draft = null;
      return hadDraft;
    };
    const cancel = () => {
      if (active && end() && !this.#disposed) this.#emit();
    };
    this.#cancelGesture = cancel;
    return {
      get candidate() {
        return candidate;
      },
      update: (command: Command): Result<EditorDocument> => {
        if (!active)
          return {
            ok: false,
            error: new EditorError(
              "stale_gesture",
              "Gesture is no longer active",
              "gesture",
            ),
          };
        const result = executeCommand(base, command, { gesture: true });
        if (result.ok) {
          candidate = frozenValid(result.value);
          this.#draft = candidate;
          this.#emit();
        }
        return result;
      },
      cancel,
      commit: (): boolean => {
        if (!active) return false;
        const value = candidate;
        const hadDraft = end();
        if (sameJson(value, base)) {
          if (hadDraft) this.#emit();
          return false;
        }
        // Updates validated only the shape; the commit runs every dispatch check.
        try {
          validateDocument(value);
        } catch {
          if (!this.#disposed) this.#emit();
          return false;
        }
        this.#commit(value);
        return true;
      },
    };
  }
  #owners = new Set<{ dispose(): void | Promise<void> }>();
  #disposal: Promise<void> | null = null;
  /**
   * Disposes `resource` when the session is disposed. Returns a function that releases it from the
   * session without disposing it.
   */
  own(resource: { dispose(): void | Promise<void> }): () => void {
    this.#active();
    this.#owners.add(resource);
    return () => {
      this.#owners.delete(resource);
    };
  }
  /**
   * Ends the session: cancels a gesture, drops listeners, history and clipboard, and disposes every
   * owned resource. Idempotent; every call returns the same promise, which rejects with an
   * `AggregateError` when any resource's disposal failed.
   */
  dispose(): Promise<void> {
    if (this.#disposal) return this.#disposal;
    this.#cancelGesture?.();
    this.#disposed = true;
    this.#generation++;
    this.#listeners.clear();
    this.#undo = [];
    this.#redo = [];
    this.#clipboard = { clips: [] };
    const resources = [...this.#owners];
    this.#owners.clear();
    this.#disposal = Promise.allSettled(
      resources.map((resource) =>
        Promise.resolve().then(() => resource.dispose()),
      ),
    ).then((results) => {
      const failures = results.filter(
        (r): r is PromiseRejectedResult => r.status === "rejected",
      );
      if (failures.length)
        throw new AggregateError(
          failures.map((r) => r.reason as unknown),
          "Session cleanup failed",
        );
    });
    return this.#disposal;
  }
}
function refused(
  code: string,
  message: string,
  operation = "edit",
  entityId?: string,
): Result<never> {
  return {
    ok: false,
    error: new EditorError(code, message, operation, entityId),
  };
}
function extractedTimeline(project: Project): string {
  const { data: _data, id: _id, name: _name, ...rest } = project;
  const unnamed = ({ name: _named, ...node }: { readonly name?: string }) =>
    node;
  return JSON.stringify({
    ...rest,
    timeline: { ...rest.timeline, tracks: rest.timeline.tracks.map(unnamed) },
    ...(rest.audio
      ? { audio: { ...rest.audio, buses: rest.audio.buses?.map(unnamed) } }
      : {}),
  });
}
/** Creates an {@link EditorSession}; see its constructor for the options and their defaults. */
export function createEditor(
  options: {
    document?: EditorDocument;
    historyLimit?: number;
    historyByteLimit?: number;
  } = {},
): EditorSession {
  return new EditorSession(
    options.document,
    options.historyLimit,
    options.historyByteLimit,
  );
}

/** {@link jsonBytes} of frozen objects, which cannot change. */
const frozenBytes = new WeakMap<object, number>();

/** UTF-8 bytes of `text` as a JSON string, with quotes and without escapes. */
function stringBytes(text: string): number {
  let bytes = 2;
  for (let i = 0; i < text.length; i++) {
    const unit = text.charCodeAt(i);
    // A surrogate is half of a 4-byte character.
    bytes +=
      unit < 0x80
        ? 1
        : unit < 0x800
          ? 2
          : unit >= 0xd800 && unit < 0xe000
            ? 2
            : 3;
  }
  return bytes;
}

function primitiveBytes(value: unknown): number {
  if (typeof value === "string") return stringBytes(value);
  if (
    typeof value === "number" ||
    typeof value === "boolean" ||
    typeof value === "bigint"
  )
    return String(value).length;
  // `null`; `undefined`, functions and symbols are omitted.
  return value === null ? 4 : 0;
}

/** The fields a plain object serializes, as `JSON.stringify` writes them. */
function serializedEntries(value: object): [string, unknown][] {
  return Object.entries(value).filter(
    ([, field]) => field !== undefined && typeof field !== "function",
  );
}

/**
 * Approximate `JSON.stringify(value)` byte length (strings unescaped), without building the string.
 * Sizes of frozen parts are cached, so shared parts are measured once.
 */
function jsonBytes(value: unknown): number {
  if (value === null || typeof value !== "object") return primitiveBytes(value);
  const known = frozenBytes.get(value);
  if (known !== undefined) return known;
  let bytes: number;
  if (Array.isArray(value)) {
    bytes = 1 + Math.max(value.length, 1);
    for (const item of value as unknown[]) bytes += jsonBytes(item ?? null);
  } else {
    const entries = serializedEntries(value);
    bytes = 1 + Math.max(entries.length, 1);
    for (const [key, field] of entries)
      bytes += stringBytes(key) + 1 + jsonBytes(field);
  }
  if (Object.isFrozen(value)) frozenBytes.set(value, bytes);
  return bytes;
}

/**
 * Approximate bytes an undo step holds beyond `after` (the next document): the serialized size of
 * its parts that are not the same objects as `after`'s. Edits share unchanged parts, so renaming a
 * marker in a project with a huge image sequence costs a few hundred bytes. Array items match
 * `after`'s by identity anywhere, then by `id`, then by position; moved parts count whole, so the
 * estimate errs high.
 */
function stepBytes(step: unknown, after: unknown): number {
  if (step === after) return 0;
  if (step === null || typeof step !== "object") return primitiveBytes(step);
  if (
    after === null ||
    typeof after !== "object" ||
    Array.isArray(step) !== Array.isArray(after)
  )
    return jsonBytes(step);
  if (Array.isArray(step)) {
    const later = after as unknown[];
    const kept = new Set(later);
    let byId: Map<unknown, unknown> | null = null;
    const idOf = (item: unknown) =>
      item !== null && typeof item === "object"
        ? (item as { id?: unknown }).id
        : undefined;
    let bytes = 1 + Math.max(step.length, 1);
    step.forEach((item: unknown, index) => {
      if (kept.has(item)) return;
      const id = idOf(item);
      let counterpart: unknown = later[index];
      if (typeof id === "string") {
        byId ??= new Map(later.map((other) => [idOf(other), other]));
        if (byId.has(id)) counterpart = byId.get(id);
      }
      bytes += stepBytes(item ?? null, counterpart);
    });
    return bytes;
  }
  const entries = serializedEntries(step);
  let bytes = 1 + Math.max(entries.length, 1);
  for (const [key, field] of entries)
    bytes +=
      stringBytes(key) +
      1 +
      stepBytes(field, (after as Record<string, unknown>)[key]);
  return bytes;
}
