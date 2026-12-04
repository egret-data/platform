select nation, count(*) as orders, sum(total_price) as revenue
from {{ ref('orders_enriched') }}
group by 1
