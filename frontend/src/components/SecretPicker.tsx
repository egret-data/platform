import { useEffect, useRef, useState } from "react";

import { useSecrets } from "@/api/secrets";
import { pickableSecrets } from "@/lib/systemSecrets";
import { errorText } from "@/lib/errorText";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";

export interface SecretSelection {
  secret_id?: string;
  new_secret?: { name: string; value: string };
}

interface SecretPickerProps {
  ws: string;
  value: SecretSelection;
  /** True when the connection being edited already has a secret on the server. */
  hasExisting?: boolean;
  onChange: (v: SecretSelection) => void;
  /** Reports whether the picker is showing a stale-secret error that must block saving. */
  onInvalidChange?: (invalid: boolean) => void;
}

// Sentinel select values — must not collide with a real secret id.
const KEEP = "__keep__";
const NEW = "__new__";

/**
 * Controlled secret picker for connection forms. Lets the user reference an
 * existing named workspace secret, create a new one inline, or (on edit) keep
 * the current secret untouched.
 *
 * Emitted selection:
 *   - keep current  → `{}` (no secret fields → backend keeps the existing one)
 *   - pick existing → `{ secret_id }`
 *   - new secret    → `{ new_secret: { name, value } }`
 */
export function SecretPicker({
  ws,
  value,
  hasExisting,
  onChange,
  onInvalidChange,
}: SecretPickerProps) {
  const { data: secretsData, isLoading, isError, error, refetch } = useSecrets(ws);
  const items = pickableSecrets(secretsData ?? []);
  const selectedSecret = value.secret_id
    ? (secretsData ?? []).find((s) => s.id === value.secret_id)
    : undefined;
  // A selected id can be absent while the list is still loading or failed, or
  // after a successful load because the secret was deleted or is system-managed.
  const missingSecretId =
    value.secret_id && !items.some((s) => s.id === value.secret_id) ? value.secret_id : null;
  const fallbackSecretId = (isLoading || isError) ? missingSecretId : null;
  const staleSecretId =
    secretsData !== undefined && !isLoading && !isError ? missingSecretId : null;

  const [removedSecretId, setRemovedSecretId] = useState<string | null>(null);
  const clearedStaleRef = useRef<string | null>(null);

  // Keep the stale id visible as an error after the parent form drops it, and
  // drop the error as soon as the form selects another valid secret.
  if (staleSecretId && removedSecretId !== staleSecretId) {
    setRemovedSecretId(staleSecretId);
  }
  if (
    removedSecretId &&
    (value.new_secret || (value.secret_id && value.secret_id !== removedSecretId))
  ) {
    setRemovedSecretId(null);
  }

  // A loaded list that no longer contains the selected id must clear it from
  // the form so the old id cannot be submitted.
  useEffect(() => {
    if (!staleSecretId) {
      clearedStaleRef.current = null;
      return;
    }
    if (clearedStaleRef.current === staleSecretId) return;
    clearedStaleRef.current = staleSecretId;
    onChange({});
  }, [staleSecretId, onChange]);

  // Local fields for the inline "new secret" form.
  const [newName, setNewName] = useState(value.new_secret?.name ?? "");
  const [newValue, setNewValue] = useState(value.new_secret?.value ?? "");

  const showStaleError = Boolean(staleSecretId || removedSecretId);

  useEffect(() => {
    onInvalidChange?.(showStaleError);
  }, [showStaleError, onInvalidChange]);

  // Derive the current Select value from the controlled selection.
  let selectValue: string;
  if (showStaleError) {
    // Leave the field unselected so the missing id is not shown as valid.
    selectValue = "";
  } else if (value.secret_id) {
    selectValue = value.secret_id;
  } else if (value.new_secret) {
    selectValue = NEW;
  } else {
    // No secret fields set: keep-current (edit) or unselected (create).
    selectValue = hasExisting ? KEEP : "";
  }

  function handleSelect(next: string) {
    setRemovedSecretId(null);
    if (next === KEEP) {
      onChange({});
    } else if (next === NEW) {
      onChange({ new_secret: { name: newName, value: newValue } });
    } else {
      onChange({ secret_id: next });
    }
  }

  function handleNewName(name: string) {
    setNewName(name);
    onChange({ new_secret: { name, value: newValue } });
  }

  function handleNewValue(val: string) {
    setNewValue(val);
    onChange({ new_secret: { name: newName, value: val } });
  }

  const showNew = value.new_secret !== undefined;

  return (
    <div className="space-y-2">
      <Label htmlFor="secret-picker">Secret</Label>
      {isError && (
        <Alert variant="destructive">
          <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
            <span>{errorText(error, "Could not load secrets.")}</span>
            <Button type="button" variant="outline" size="sm" onClick={() => void refetch()}>
              Retry
            </Button>
          </AlertDescription>
        </Alert>
      )}
      <Select value={selectValue} onValueChange={handleSelect} disabled={isLoading}>
        <SelectTrigger
          id="secret-picker"
          className="w-full"
          aria-invalid={showStaleError || undefined}
          aria-describedby={showStaleError ? "secret-picker-error" : undefined}
        >
          <SelectValue placeholder="Select a secret" />
        </SelectTrigger>
        <SelectContent>
          {hasExisting && <SelectItem value={KEEP}>Keep current secret</SelectItem>}
          {fallbackSecretId && (
            <SelectItem value={fallbackSecretId}>
              {selectedSecret
                ? `Selected secret: ${selectedSecret.name} (${fallbackSecretId})`
                : `Selected secret: ${fallbackSecretId}`}
            </SelectItem>
          )}
          {items.map((s) => (
            <SelectItem key={s.id} value={s.id}>
              {s.name}
            </SelectItem>
          ))}
          <SelectItem value={NEW}>＋ New secret</SelectItem>
        </SelectContent>
      </Select>
      {isLoading && <ListSkeleton rows={2} cols={1} />}
      {showStaleError && (
        <p id="secret-picker-error" className="text-xs text-destructive">
          This secret no longer exists — pick another
        </p>
      )}

      {showNew && (
        <div className="space-y-3 pt-1">
          <div className="space-y-1.5">
            <Label htmlFor="new-secret-name">New secret name</Label>
            <Input
              id="new-secret-name"
              className="w-full"
              value={newName}
              onChange={(e) => handleNewName(e.target.value)}
              placeholder="e.g. prod-s3-secret"
            />
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="new-secret-value">New secret value</Label>
            <Input
              id="new-secret-value"
              type="password"
              className="w-full"
              value={newValue}
              onChange={(e) => handleNewValue(e.target.value)}
              placeholder="Enter a value"
              autoComplete="new-password"
            />
          </div>
        </div>
      )}
    </div>
  );
}

export default SecretPicker;
