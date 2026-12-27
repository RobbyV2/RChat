CREATE TABLE IF NOT EXISTS mesh_mqtt_lease(
  id {INT} PRIMARY KEY CHECK(id=1), holder {BYTES} NOT NULL, expires_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS mesh_mqtt_counters(
  sender {INT} PRIMARY KEY, packet_id {INT} NOT NULL CHECK(packet_id BETWEEN 1 AND 4294967295));
