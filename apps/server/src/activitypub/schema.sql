-- Keys and delivery cursors belong to the particular account that opted in.
-- A new registration at the same handle never inherits that actor's state.
CREATE TABLE IF NOT EXISTS ap_keys(
    username TEXT PRIMARY KEY REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE,
    uid {INT} NOT NULL UNIQUE, public_key TEXT NOT NULL, secret {BYTES} NOT NULL, created_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS ap_actors(
    id TEXT PRIMARY KEY, host TEXT NOT NULL, username TEXT NOT NULL, name TEXT NOT NULL,
    inbox TEXT NOT NULL, key_id TEXT NOT NULL, public_key TEXT NOT NULL, fetched_at {INT} NOT NULL,
    UNIQUE(host,username));
CREATE INDEX IF NOT EXISTS idx_ap_actors_cache ON ap_actors(fetched_at,id);
CREATE TABLE IF NOT EXISTS ap_follows(
    local_uid {INT} NOT NULL, remote TEXT NOT NULL, direction TEXT NOT NULL CHECK(direction IN ('in','out')),
    state TEXT NOT NULL CHECK(state IN ('pending','accepted')), activity TEXT NOT NULL, created_at {INT} NOT NULL,
    PRIMARY KEY(local_uid,remote,direction));
CREATE INDEX IF NOT EXISTS idx_ap_follows_activity ON ap_follows(local_uid,direction,activity);
CREATE INDEX IF NOT EXISTS idx_ap_follows_remote ON ap_follows(remote,local_uid);
CREATE INDEX IF NOT EXISTS idx_ap_follows_accepted ON ap_follows(local_uid,direction,state,remote);
-- Deletion keeps the public id and its provenance. No post body or copied
-- attachment is retained in this table.
CREATE TABLE IF NOT EXISTS ap_publications(
    post {INT} PRIMARY KEY, username TEXT NOT NULL, uid {INT} NOT NULL, activity TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL CHECK(kind IN ('Create','Update','Delete')), created_at {INT} NOT NULL, updated_at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_ap_publications_outbox ON ap_publications(uid,updated_at DESC,post DESC);
CREATE TABLE IF NOT EXISTS ap_posts(
    id TEXT PRIMARY KEY, actor TEXT NOT NULL, body TEXT NOT NULL, url TEXT NOT NULL,
    reply_to TEXT, published_at {INT} NOT NULL, updated_at {INT} NOT NULL, deleted_at {INT});
CREATE INDEX IF NOT EXISTS idx_ap_posts_author ON ap_posts(actor,published_at DESC,id);
CREATE INDEX IF NOT EXISTS idx_ap_posts_deleted ON ap_posts(deleted_at,id);
CREATE TABLE IF NOT EXISTS ap_feed(
    local_uid {INT} NOT NULL, post TEXT NOT NULL, actor TEXT NOT NULL, activity TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('Create','Announce')), received_at {INT} NOT NULL,
    PRIMARY KEY(local_uid,activity));
CREATE INDEX IF NOT EXISTS idx_ap_feed_post ON ap_feed(post);
CREATE INDEX IF NOT EXISTS idx_ap_feed_actor ON ap_feed(local_uid,actor);
CREATE INDEX IF NOT EXISTS idx_ap_feed_remote ON ap_feed(actor);
CREATE INDEX IF NOT EXISTS idx_ap_feed_page ON ap_feed(local_uid,received_at DESC,activity DESC);
CREATE TABLE IF NOT EXISTS ap_reactions(
    local_uid {INT} NOT NULL, remote TEXT NOT NULL, object TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('Like','Announce')), direction TEXT NOT NULL CHECK(direction IN ('in','out')),
    activity TEXT NOT NULL, created_at {INT} NOT NULL,
    PRIMARY KEY(local_uid,remote,object,kind,direction));
CREATE INDEX IF NOT EXISTS idx_ap_reactions_activity ON ap_reactions(local_uid,direction,activity);
CREATE INDEX IF NOT EXISTS idx_ap_reactions_post ON ap_reactions(object,local_uid,kind);
CREATE INDEX IF NOT EXISTS idx_ap_reactions_remote ON ap_reactions(remote);
CREATE TABLE IF NOT EXISTS ap_moderation(
    local_uid {INT} NOT NULL, remote TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('mute','block')),
    created_at {INT} NOT NULL, PRIMARY KEY(local_uid,remote,kind));
CREATE TABLE IF NOT EXISTS ap_received(
    local_uid {INT} NOT NULL, activity TEXT NOT NULL, actor TEXT NOT NULL, received_at {INT} NOT NULL,
    PRIMARY KEY(local_uid,activity));
CREATE INDEX IF NOT EXISTS idx_ap_received_held ON ap_received(local_uid,received_at);
CREATE INDEX IF NOT EXISTS idx_ap_received_expiry ON ap_received(received_at);
CREATE INDEX IF NOT EXISTS idx_ap_moderation_remote ON ap_moderation(remote);
CREATE INDEX IF NOT EXISTS idx_ap_publications_tombstones ON ap_publications(updated_at,post) WHERE kind='Delete';
CREATE INDEX IF NOT EXISTS idx_ap_posts_cleanup ON ap_posts(updated_at,id);
