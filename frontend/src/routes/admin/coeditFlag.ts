// The admin "Edit together" row is hidden until the server can co-edit. `SheetsSettingsResponse` does not say so yet:
// it carries only `coedit` (off/on) and no readiness field (`coedit_ready`), so the switch-on commit flips this
// constant to true together with the backend `coedit::READY` flag.
export const COEDIT_AVAILABLE = false;
