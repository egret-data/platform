-- A delete may carry the person's statement that the cluster objects are already gone (design
-- 2027-01-01 §5). The reconciler acts on it later, so it is kept with what is wanted.
ALTER TABLE airflow.instances
    ADD COLUMN cluster_already_removed boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT instances_cluster_removed_only_on_delete
        CHECK (NOT cluster_already_removed OR desired = 'deleted');
