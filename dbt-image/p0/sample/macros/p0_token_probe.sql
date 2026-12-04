{#- P0 spike only: probes whether dbt-trino re-reads the engine token during one invocation.
    dbt run-operation token_probe --args '{rounds: 8, pause_s: 5}' : one short query per round with a pause between. -#}
{% macro token_probe(rounds=8, pause_s=5) %}
  {% for i in range(rounds) %}
    {% set r = run_query("select to_unixtime(current_timestamp) as ts, " ~ i ~ " as i") %}
    {{ log("round " ~ i ~ " ok, server ts " ~ r.columns[0].values()[0], info=true) }}
    {# no sleep in dbt's Jinja: burn ~pause_s seconds server-side instead (cross join count, ~5 s on the demo engine) #}
    {% do run_query("select count(*) from demo_warehouse.raw.orders a cross join demo_warehouse.raw.orders b cross join (select 1 from demo_warehouse.raw.customer limit 100) c") %}
  {% endfor %}
{% endmacro %}
