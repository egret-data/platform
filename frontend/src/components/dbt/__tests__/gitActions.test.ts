import { describe, expect, it } from "vitest";
import type { DbtGitSummaryDto } from "@/api/generated/model";
import { gitMenu, gitPrimaryAction } from "../gitActions";

const git = (over: Partial<DbtGitSummaryDto>): DbtGitSummaryDto => ({
  branch: "feature/x", protected_branch: false, ahead: 0, behind: 0, changed: 0, ...over,
});

describe("gitPrimaryAction", () => {
  it("offers Create branch for changes on the protected default branch, never a commit", () => {
    expect(gitPrimaryAction(git({ branch: "main", protected_branch: true, changed: 2 })).kind).toBe("create_branch");
  });
  it("offers Commit and sync for changes on any other branch", () => {
    expect(gitPrimaryAction(git({ changed: 1 })).kind).toBe("commit_sync");
  });
  it("prefers committing over pulling when there are both changes and a remote that moved", () => {
    expect(gitPrimaryAction(git({ changed: 1, behind: 3 })).kind).toBe("commit_sync");
  });
  it("offers Pull when clean and behind, Push when clean and only ahead", () => {
    expect(gitPrimaryAction(git({ behind: 2 })).kind).toBe("pull");
    expect(gitPrimaryAction(git({ ahead: 2 })).kind).toBe("push");
    expect(gitPrimaryAction(git({ ahead: 2, behind: 1 })).kind).toBe("pull");
  });
  it("offers nothing when level and clean, and says why", () => {
    const p = gitPrimaryAction(git({}));
    expect(p.kind).toBe("none");
    expect(p.reason).toBeTruthy();
  });
  it("offers nothing before the session reports its git state", () => {
    expect(gitPrimaryAction(undefined).kind).toBe("none");
  });
});

describe("gitMenu", () => {
  const by = (g: DbtGitSummaryDto | undefined) => Object.fromEntries(gitMenu(g).map((i) => [i.id, i]));
  it("disables Push with nothing ahead and Revert with nothing changed, each with a reason", () => {
    const m = by(git({}));
    expect(m.push).toMatchObject({ disabled: true });
    expect(m.push.reason).toBeTruthy();
    expect(m.revert).toMatchObject({ disabled: true });
    expect(m.pull.disabled).toBe(false);
  });
  it("enables them when there is something to act on", () => {
    const m = by(git({ ahead: 1, changed: 3 }));
    expect(m.push.disabled).toBe(false);
    expect(m.revert.disabled).toBe(false);
  });
  it("disables everything before the git state is known", () => {
    expect(gitMenu(undefined).every((i) => i.disabled && i.reason)).toBe(true);
  });
});
