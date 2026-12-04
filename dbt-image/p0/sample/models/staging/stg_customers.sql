select c.custkey as customer_id, c.name as customer_name, n.name as nation
from {{ source('tpch', 'customer') }} c
join {{ source('tpch', 'nation') }} n on n.nationkey = c.nationkey
