/** The fixed sentences of the form (design A6, section 4, and picture 11). */
export const TEXTS = {
  title: "New scheduled dbt job",
  subtitle: "Fill in the form. Egret writes the DAG file and opens a pull request.",
  noEnvironment: "This project does not run on Airflow yet. The job starts after an administrator connects it.",
  cannotWrite: "The git token may not write files. An administrator can replace it in the project's settings.",
  noPullRequests: "This project has no connected git host, so Egret cannot open a pull request for it.",
  environments: "Runs on staging and on production, each after a release is deployed there. Switch it off per environment under Pipelines.",
  clockChanges: "On the night the clock changes, a start in the missing hour runs an hour later.",
  buildHint: "A model's name, a folder or a tag. Add + to build what depends on it. For example: stg_orders+ or tag:daily",
  noRelease: "Cannot count yet: this project has no release.",
  seeds: "Seeds and snapshots are built too.",
  finishForm: "Finish the form to see the file",
  onlyCopy: "This file is the only copy of the job. If someone edits it by hand, it opens in Studio instead of this form.",
  nameExists: "A pipeline with this name exists.",
} as const;

export const retriesText = (n: number) => (n === 0 ? "Do not try again" : `Try ${n} more ${n === 1 ? "time" : "times"}`);
