-- SPDX-License-Identifier: MPL-2.0
-- Inputs: the site's publication_zone and the observation instant.
-- PostgreSQL resolves repeated midnight to the later occurrence. When
-- the preceding second is already tomorrow, bisect the intervening UTC
-- seconds to find the first change of local date. Ordinary days, including
-- a skipped midnight landing at the start of a new date, take no steps.
WITH RECURSIVE local_day AS (
    SELECT (s.observed AT TIME ZONE s.publication_zone)::date AS local_date
), bounds(lo, hi) AS (
    SELECT date_trunc('second', s.observed),
           (local_date + 1)::timestamp AT TIME ZONE s.publication_zone
    FROM local_day
    UNION ALL
    SELECT CASE WHEN same_day THEN middle ELSE lo END,
           CASE WHEN same_day THEN hi ELSE middle END
    FROM bounds CROSS JOIN local_day
    CROSS JOIN LATERAL (SELECT lo + date_trunc('second', (hi - lo) / 2) AS middle) m
    CROSS JOIN LATERAL (SELECT (middle AT TIME ZONE s.publication_zone)::date = local_date AS same_day) d
    WHERE hi - lo > interval '1 second'
      AND ((hi - interval '1 second') AT TIME ZONE s.publication_zone)::date <> local_date
)
SELECT local_date, min(hi) AS next_day_at FROM bounds CROSS JOIN local_day GROUP BY local_date
