CREATE TABLE IF NOT EXISTS fed_room_choices(
  room TEXT NOT NULL, target TEXT NOT NULL, actor TEXT NOT NULL, emoji TEXT NOT NULL,
  stamp {INT} NOT NULL, event TEXT NOT NULL,
  PRIMARY KEY(room,target,actor,emoji),
  FOREIGN KEY(room,target) REFERENCES fed_room_log(room,event) ON DELETE CASCADE);
