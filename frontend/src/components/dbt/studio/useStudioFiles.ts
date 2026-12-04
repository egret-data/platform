import { useCallback, useEffect, useMemo, useReducer, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import {
  dbtDeleteFile,
  dbtMoveFile,
  dbtReadFile,
  dbtSaveFile,
  useDbtListFiles,
} from "@/api/generated/dbt/dbt";
import { bufferKey, clearBuffer, listBufferedPaths, pruneBuffers, readBuffer, writeBuffer } from "../buffers";
import { dbtErrorKind, dbtErrorMessage } from "../dbtErrors";
import { buildTree, duplicateName, joinPath } from "../fileTree";
import { EMPTY_OPEN_FILES, isDirty, openFilesReducer } from "../openFiles";
import { invalidateSession, useNotReadyRefresh } from "./session";
import { useStorageUser } from "./useStorageUser";

/** A save the server refused with 409 `file_changed`: the dialog resolves it. */
export interface SaveConflict {
  path: string;
}

/**
 * Everything about the files of one session: the tree, the open tabs and their
 * unsaved text, saving with `base_sha256`, and the explorer's operations.
 * The Studio shell owns one of these and hands slices to the panes.
 */
export function useStudioFiles(ws: string, id: string, branch: string) {
  const qc = useQueryClient();
  const user = useStorageUser();
  const notReady = useNotReadyRefresh(ws, id);
  const [state, dispatch] = useReducer(openFilesReducer, EMPTY_OPEN_FILES);
  const [conflict, setConflict] = useState<SaveConflict | null>(null);
  const stateRef = useRef(state);
  useEffect(() => {
    stateRef.current = state;
  });

  const list = useDbtListFiles(ws, id, { path: "", recursive: true }, { query: { retry: false } });
  const entries = useMemo(() => (list.data?.status === 200 ? list.data.data.entries : []), [list.data]);
  const tree = useMemo(() => buildTree(entries), [entries]);
  const paths = useMemo(() => new Set(entries.map((e) => e.path)), [entries]);
  useEffect(() => {
    if (list.error) notReady(list.error);
  }, [list.error, notReady]);

  const key = useCallback((path: string) => bufferKey(user, ws, id, branch, path), [user, ws, id, branch]);

  useEffect(() => pruneBuffers(), []);

  const afterWrite = useCallback(() => {
    void invalidateSession(qc, ws, id, "/files");
    void invalidateSession(qc, ws, id, "/git");
    void invalidateSession(qc, ws, id, "");
  }, [qc, ws, id]);

  const load = useCallback(
    async (path: string) => {
      try {
        const r = await dbtReadFile(ws, id, { path });
        if (r.status !== 200) throw new Error("The file could not be read.");
        const binary = r.data.encoding === "base64";
        const stored = binary ? null : readBuffer(key(path));
        const restored =
          stored && stored.text !== r.data.content ? { text: stored.text, base: stored.base } : undefined;
        if (stored && !restored) clearBuffer(key(path));
        dispatch({ type: "loaded", path, content: r.data.content, sha: r.data.sha256, binary, restored });
      } catch (e) {
        notReady(e);
        dispatch({ type: "load_failed", path, error: dbtErrorMessage(e, "The file could not be read.") });
      }
    },
    [ws, id, key, notReady],
  );

  const open = useCallback(
    (path: string) => {
      const known = stateRef.current.tabs.find((t) => t.path === path);
      dispatch({ type: "open", path });
      if (!known || known.status === "error") void load(path);
    },
    [load],
  );

  const edit = useCallback(
    (path: string, text: string) => {
      dispatch({ type: "edit", path, text });
      const tab = stateRef.current.tabs.find((t) => t.path === path);
      if (!tab) return;
      if (text === tab.saved) clearBuffer(key(path));
      else writeBuffer(key(path), { text, base: tab.baseSha });
    },
    [key],
  );

  /** `overwrite` is the conflict dialog's "keep mine": save without the base hash. */
  const save = useCallback(
    async (path: string, opts: { overwrite?: boolean } = {}): Promise<boolean> => {
      const tab = stateRef.current.tabs.find((t) => t.path === path);
      if (!tab || tab.status !== "ready" || tab.binary) return false;
      const text = tab.text;
      try {
        const r = await dbtSaveFile(
          ws,
          id,
          { content: text, encoding: "utf8", base_sha256: opts.overwrite ? null : tab.baseSha },
          { path },
        );
        if (r.status !== 200) throw new Error("The file could not be saved.");
        dispatch({ type: "saved", path, text, sha: r.data.sha256 });
        // Typing during the request keeps its own buffer.
        if (stateRef.current.tabs.find((t) => t.path === path)?.text === text) clearBuffer(key(path));
        setConflict(null);
        afterWrite();
        // A .yml defines sources, columns and tests: the index behind autocomplete follows it.
        if (/\.ya?ml$/i.test(path)) void invalidateSession(qc, ws, id, "/manifest/index");
        return true;
      } catch (e) {
        if (dbtErrorKind(e) === "file_changed") setConflict({ path });
        else if (!notReady(e)) toast.error(dbtErrorMessage(e, "The file could not be saved."));
        return false;
      }
    },
    [ws, id, key, afterWrite, notReady, qc],
  );

  /** The conflict dialog's "use theirs": drop my edits, show what the server has now. */
  const reloadFromServer = useCallback(
    async (path: string) => {
      try {
        const r = await dbtReadFile(ws, id, { path });
        if (r.status !== 200) throw new Error("The file could not be read.");
        clearBuffer(key(path));
        dispatch({ type: "discard", path, content: r.data.content, sha: r.data.sha256 });
        setConflict(null);
      } catch (e) {
        toast.error(dbtErrorMessage(e, "The file could not be read."));
      }
    },
    [ws, id, key],
  );

  const close = useCallback(
    (path: string) => {
      // Closing keeps the unsaved text in storage: reopening restores it.
      dispatch({ type: "close", path });
    },
    [],
  );

  const discard = useCallback(
    (path: string) => {
      const tab = stateRef.current.tabs.find((t) => t.path === path);
      if (!tab) return;
      clearBuffer(key(path));
      dispatch({ type: "discard", path, content: tab.saved, sha: tab.baseSha ?? "" });
    },
    [key],
  );

  const createFile = useCallback(
    async (dir: string, name: string, content = ""): Promise<string | null> => {
      const path = joinPath(dir, name);
      if (paths.has(path)) {
        toast.error(`${path} already exists.`);
        return null;
      }
      try {
        await dbtSaveFile(ws, id, { content, encoding: "utf8", base_sha256: null }, { path });
        afterWrite();
        return path;
      } catch (e) {
        if (dbtErrorKind(e) === "path_exists") afterWrite();
        if (!notReady(e)) toast.error(dbtErrorMessage(e, "The file could not be created."));
        return null;
      }
    },
    [ws, id, paths, afterWrite, notReady],
  );

  /** The API has no "create folder": a folder exists once it holds a file, so seed `.gitkeep`. */
  const createFolder = useCallback((dir: string, name: string) => createFile(joinPath(dir, name), ".gitkeep"), [createFile]);

  const rename = useCallback(
    async (from: string, to: string): Promise<boolean> => {
      if (paths.has(to)) {
        toast.error(`${to} already exists.`);
        return false;
      }
      try {
        await dbtMoveFile(ws, id, { from, to });
        // Closed files keep their buffers too: move every one under the old path.
        for (const p of listBufferedPaths(user, ws, id, branch)) {
          if (p === from || p.startsWith(`${from}/`)) {
            const stored = readBuffer(key(p));
            clearBuffer(key(p));
            if (stored) writeBuffer(key(to + p.slice(from.length)), stored);
          }
        }
        dispatch({ type: "renamed", from, to });
        afterWrite();
        return true;
      } catch (e) {
        if (!notReady(e)) toast.error(dbtErrorMessage(e, "The file could not be renamed."));
        return false;
      }
    },
    [user, ws, id, branch, paths, key, afterWrite, notReady],
  );

  const duplicate = useCallback(
    async (path: string): Promise<string | null> => {
      try {
        const r = await dbtReadFile(ws, id, { path });
        if (r.status !== 200 || r.data.encoding === "base64") throw new Error("Only text files can be duplicated.");
        return await createFile("", duplicateName(path, paths), r.data.content);
      } catch (e) {
        if (!notReady(e)) toast.error(dbtErrorMessage(e, "The file could not be duplicated."));
        return null;
      }
    },
    [ws, id, paths, createFile, notReady],
  );

  const remove = useCallback(
    async (path: string): Promise<boolean> => {
      try {
        await dbtDeleteFile(ws, id, { path });
        for (const p of listBufferedPaths(user, ws, id, branch)) {
          if (p === path || p.startsWith(`${path}/`)) clearBuffer(key(p));
        }
        dispatch({ type: "removed", path });
        afterWrite();
        return true;
      } catch (e) {
        if (!notReady(e)) toast.error(dbtErrorMessage(e, "The file could not be deleted."));
        return false;
      }
    },
    [user, ws, id, branch, key, afterWrite, notReady],
  );

  /** A checkout or revert changed the files under the tabs: re-read the clean ones. */
  const reloadClean = useCallback(() => {
    for (const t of stateRef.current.tabs) {
      if (t.status === "ready" && !isDirty(t)) void load(t.path);
    }
  }, [load]);

  const activeTab = state.tabs.find((t) => t.path === state.active) ?? null;

  return {
    entries,
    tree,
    paths,
    loading: list.isLoading,
    listError: list.error,
    tabs: state.tabs,
    active: state.active,
    activeTab,
    activate: (path: string) => dispatch({ type: "activate", path }),
    open,
    edit,
    save,
    close,
    discard,
    conflict,
    dismissConflict: () => setConflict(null),
    reloadFromServer,
    createFile,
    createFolder,
    rename,
    duplicate,
    remove,
    reloadClean,
    refreshFiles: afterWrite,
  };
}

export type StudioFiles = ReturnType<typeof useStudioFiles>;
