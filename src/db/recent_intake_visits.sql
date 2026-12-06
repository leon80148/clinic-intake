-- Keep encounter keys inside PostgreSQL. Only the two clinical lists leave this query.
WITH patient_rows AS (
    SELECT btrim("date") AS visit_date, coalesce(btrim("time"), '') AS visit_time,
           coalesce(nullif(btrim(labdt), ''), nullif(btrim(labno), '')) AS diagnosis
    FROM co03l
    WHERE ltrim(btrim(kcstmr), '0') = ltrim($1, '0')
      AND btrim("date") ~ '^[0-9]{7}$' AND btrim("date") < $2
), visits AS (
    SELECT visit_date, visit_time,
           array_remove(array_agg(DISTINCT diagnosis ORDER BY diagnosis), NULL) AS diagnoses
    FROM patient_rows
    GROUP BY visit_date, visit_time
    ORDER BY visit_date DESC, visit_time DESC
    LIMIT 3
)
SELECT v.diagnoses[1:10] AS diagnoses,
       ARRAY(
           SELECT DISTINCT coalesce(nullif(btrim(d.ddesc2), ''), nullif(btrim(d.ddesc), '')) AS name
           FROM co02m m
           JOIN co09d d ON d.kdrug = btrim(m.dno) OR d.dno = btrim(m.dno)
           WHERE m.idate = v.visit_date AND coalesce(btrim(m.itime), '') = v.visit_time
             AND ltrim(btrim(m.kcstmr), '0') = ltrim($1, '0')
             AND nullif(btrim(m.dno), '') IS NOT NULL
             AND btrim(d.dtype) IN ('02', '03', '04')
             AND coalesce(nullif(btrim(d.ddesc2), ''), nullif(btrim(d.ddesc), '')) IS NOT NULL
           ORDER BY name LIMIT 15
       ) AS medications
FROM visits v
ORDER BY v.visit_date DESC, v.visit_time DESC
