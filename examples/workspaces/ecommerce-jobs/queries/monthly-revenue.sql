SELECT
    date_trunc('month', placed_at) AS month,
    sum(total) AS revenue
FROM public.orders
GROUP BY month
ORDER BY month DESC
LIMIT 12;
