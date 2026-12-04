{#- P0 finding: dbt-trino's relation listing joins system.metadata.materialized_views, and on a Ranger
    profile ordinary users have no grant on the `system` catalog (egret refuses direct policies on
    compiled profiles). This override drops the join (materialized views are reported as plain
    tables/views, which dbt-trino does not need for table/view/incremental models). -#}
{% macro trino__list_relations_without_caching(relation) %}
  {% call statement('list_relations_without_caching', fetch_result=True) -%}
    select
      t.table_catalog as database,
      t.table_name as name,
      t.table_schema as schema,
      case when t.table_type = 'BASE TABLE' then 'table'
           when t.table_type = 'VIEW' then 'view'
           else t.table_type
      end as table_type
    from {{ relation.information_schema() }}.tables t
    where t.table_schema = '{{ relation.schema | lower }}'
  {% endcall %}
  {{ return(load_result('list_relations_without_caching').table) }}
{% endmacro %}
