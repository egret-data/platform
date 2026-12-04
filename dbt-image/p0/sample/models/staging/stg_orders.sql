select orderkey as order_id, custkey as customer_id, orderstatus as status,
       totalprice as total_price, orderdate as order_date
from {{ source('tpch', 'orders') }}
