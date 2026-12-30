{% macro purge_old_rows(retention_days, today) %}
  {# Trino's memory connector has no DELETE: keep the rows inside the window, then swap tables. #}
  {% set events = ref('events') %}
  {% set tmp = target.schema ~ '.__events_purge_tmp' %}
  {% set cutoff = "date_add('day', " ~ (-(retention_days | int)) ~ ", date '" ~ today ~ "')" %}
  {% do run_query('drop table if exists ' ~ tmp) %}
  {% do run_query('create table ' ~ tmp ~ ' as select * from ' ~ events ~ ' where event_date >= ' ~ cutoff) %}
  {% do run_query('drop table ' ~ events) %}
  {% do run_query('alter table ' ~ tmp ~ ' rename to ' ~ events) %}
{% endmacro %}
