{# A model that takes `seconds` and costs Trino next to nothing: a Python function that only
   sleeps, 5 s for each row. One call of more than about 60 s fails the query on one node
   ("too many errors talking to a worker node"), so the time is split into rows. #}
{% macro nap(seconds) -%}
WITH FUNCTION nap(s double) RETURNS bigint LANGUAGE PYTHON NOT DETERMINISTIC WITH (handler = 'f') AS $$
import time
def f(s):
    time.sleep(s)
    return 1
$$
SELECT sum(nap(5)) AS slept FROM UNNEST(sequence(1, {{ seconds // 5 }})) AS t(i)
{%- endmacro %}
