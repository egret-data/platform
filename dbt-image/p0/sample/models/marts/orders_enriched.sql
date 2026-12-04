select o.order_id, o.order_date, o.status, o.total_price, o.customer_id, c.customer_name, c.nation
from {{ ref('stg_orders') }} o
join {{ ref('stg_customers') }} c on c.customer_id = o.customer_id
