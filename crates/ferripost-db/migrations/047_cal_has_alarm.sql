ALTER TABLE cal_objects ADD COLUMN has_alarm INTEGER NOT NULL DEFAULT 0;
UPDATE cal_objects SET has_alarm = 1 WHERE instr(ics, 'BEGIN:VALARM') > 0;
CREATE INDEX IF NOT EXISTS idx_cal_objects_alarm
  ON cal_objects(calendar_id, has_alarm)
  WHERE has_alarm = 1;
