{#- P0 spike only: try CREATE TABLE in an arbitrary schema, to show where the user's grant ends. -#}
{% macro write_probe(schema) %}
  {% do run_query("create table if not exists demo_warehouse." ~ schema ~ ".p0_probe as select 1 as x") %}
  {{ log("created demo_warehouse." ~ schema ~ ".p0_probe", info=true) }}
{% endmacro %}
