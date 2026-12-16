select * from (values (1, 1, 'completed', 10), (2, 3, 'completed', 20), (3, 2, 'returned', 5)) as t (order_id, customer_id, status, amount)
