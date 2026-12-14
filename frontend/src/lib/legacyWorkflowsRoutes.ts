/**
 * URLs of the legacy Workflows area (`/explore/:workspace/settings/pipelines/legacy-workflows/...`).
 *
 * Pure, no React: pages, tests, redirects and the entry router all import this module, so the base
 * path lives in exactly one place. `LEGACY_WORKFLOWS_SETTINGS_PATH` is relative to
 * `/explore/:workspace/settings` for the settings router and its navigation.
 */
export const LEGACY_WORKFLOWS_SETTINGS_PATH = "pipelines/legacy-workflows";

/** `/explore/:workspace/settings/pipelines/legacy-workflows`; `ws` may be a router param like `:workspace`. */
export function legacyWorkflowsBase(ws: string): string {
  return `/explore/${ws}/settings/${LEGACY_WORKFLOWS_SETTINGS_PATH}`;
}
