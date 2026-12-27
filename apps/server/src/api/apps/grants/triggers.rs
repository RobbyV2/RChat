//! A membership, role or account may lose and regain its rights without an
//! intervening claim. Retire outstanding invitations on authority changes in
//! the mutation's own transaction. Already issued grants have separate lives.
//! Deleting membership or the source grant also cascades via foreign keys.

pub(crate) const SQLITE: [&str; 12] = [
    "CREATE TRIGGER IF NOT EXISTS app_link_member_change AFTER UPDATE OF gate,is_admin,perms ON members
     WHEN OLD.gate<>NEW.gate OR OLD.is_admin<>NEW.is_admin OR OLD.perms<>NEW.perms
     BEGIN DELETE FROM app_share_links WHERE server=OLD.server AND maker_name=OLD.username; END",
    "CREATE TRIGGER IF NOT EXISTS app_link_unassign AFTER DELETE ON user_roles
     BEGIN DELETE FROM app_share_links WHERE server=OLD.server AND maker_name=OLD.username; END",
    "CREATE TRIGGER IF NOT EXISTS app_link_reassign AFTER UPDATE ON user_roles
     BEGIN DELETE FROM app_share_links WHERE server=OLD.server AND maker_name=OLD.username; END",
    "CREATE TRIGGER IF NOT EXISTS app_link_role AFTER UPDATE OF perms,requires_totp ON roles
     WHEN OLD.perms<>NEW.perms OR OLD.requires_totp<>NEW.requires_totp
     BEGIN DELETE FROM app_share_links WHERE server=OLD.server AND maker_name IN
       (SELECT username FROM user_roles WHERE server=OLD.server AND role_id=OLD.id); END",
    "CREATE TRIGGER IF NOT EXISTS app_link_account AFTER UPDATE OF suspended_at,totp_at,password_hash ON users
     WHEN NEW.suspended_at IS NOT NULL OR OLD.totp_at IS NOT NEW.totp_at OR NEW.password_hash='!purging'
     BEGIN DELETE FROM app_share_links WHERE maker_uid=OLD.uid; END",
    "CREATE TRIGGER IF NOT EXISTS app_link_purge AFTER DELETE ON users
     BEGIN DELETE FROM app_share_links WHERE maker_uid=OLD.uid; END",
    "CREATE TRIGGER IF NOT EXISTS app_link_server AFTER UPDATE OF mod_totp,creator ON servers
     WHEN OLD.mod_totp<>NEW.mod_totp OR OLD.creator IS NOT NEW.creator
     BEGIN DELETE FROM app_share_links WHERE server=OLD.name
       AND (OLD.mod_totp<>NEW.mod_totp OR maker_name IN (OLD.creator,NEW.creator)); END",
    "CREATE TRIGGER IF NOT EXISTS app_link_ban AFTER INSERT ON server_bans
     BEGIN DELETE FROM app_share_links WHERE server=NEW.server AND maker_name=NEW.username; END",
    "CREATE TRIGGER IF NOT EXISTS app_link_ban_change AFTER UPDATE ON server_bans
     BEGIN DELETE FROM app_share_links WHERE server=NEW.server AND maker_name=NEW.username; END",
    "CREATE TRIGGER IF NOT EXISTS app_link_timeout AFTER INSERT ON member_timeouts
     BEGIN DELETE FROM app_share_links WHERE server=NEW.server AND maker_name=NEW.username; END",
    "CREATE TRIGGER IF NOT EXISTS app_link_timeout_change AFTER UPDATE ON member_timeouts
     BEGIN DELETE FROM app_share_links WHERE server=NEW.server AND maker_name=NEW.username; END",
    "CREATE TRIGGER IF NOT EXISTS app_link_grant_loss AFTER DELETE ON app_grants
     BEGIN DELETE FROM app_share_links WHERE app=OLD.app AND scope=OLD.scope AND maker_uid=OLD.uid; END",
];

pub(crate) const POSTGRES: [&str; 17] = [
    "CREATE OR REPLACE FUNCTION rchat_retire_app_links() RETURNS trigger LANGUAGE plpgsql AS $f$
     BEGIN
       IF TG_TABLE_NAME='members' THEN
         IF OLD.gate<>NEW.gate OR OLD.is_admin<>NEW.is_admin OR OLD.perms<>NEW.perms THEN
           DELETE FROM app_share_links WHERE server=OLD.server AND maker_name=OLD.username;
         END IF;
       ELSIF TG_TABLE_NAME='user_roles' THEN
         DELETE FROM app_share_links WHERE server=OLD.server AND maker_name=OLD.username;
       ELSIF TG_TABLE_NAME='roles' THEN
         IF OLD.perms<>NEW.perms OR OLD.requires_totp<>NEW.requires_totp THEN
           DELETE FROM app_share_links WHERE server=OLD.server AND maker_name IN
             (SELECT username FROM user_roles WHERE server=OLD.server AND role_id=OLD.id);
         END IF;
       ELSIF TG_TABLE_NAME='users' THEN
         IF TG_OP='DELETE' THEN
           DELETE FROM app_share_links WHERE maker_uid=OLD.uid;
         ELSIF NEW.suspended_at IS NOT NULL OR OLD.totp_at IS DISTINCT FROM NEW.totp_at OR NEW.password_hash='!purging' THEN
           DELETE FROM app_share_links WHERE maker_uid=OLD.uid;
         END IF;
       ELSIF TG_TABLE_NAME='servers' THEN
         IF OLD.mod_totp<>NEW.mod_totp OR OLD.creator IS DISTINCT FROM NEW.creator THEN
           DELETE FROM app_share_links WHERE server=OLD.name
             AND (OLD.mod_totp<>NEW.mod_totp OR maker_name IN (OLD.creator,NEW.creator));
         END IF;
       ELSIF TG_TABLE_NAME='app_grants' THEN
         DELETE FROM app_share_links WHERE app=OLD.app AND scope=OLD.scope AND maker_uid=OLD.uid;
       ELSE
         DELETE FROM app_share_links WHERE server=NEW.server AND maker_name=NEW.username;
       END IF;
       RETURN NULL;
     END $f$",
    "DROP TRIGGER IF EXISTS app_link_member_change ON members",
    "CREATE TRIGGER app_link_member_change AFTER UPDATE OF gate,is_admin,perms ON members FOR EACH ROW EXECUTE FUNCTION rchat_retire_app_links()",
    "DROP TRIGGER IF EXISTS app_link_unassign ON user_roles",
    "CREATE TRIGGER app_link_unassign AFTER DELETE OR UPDATE ON user_roles FOR EACH ROW EXECUTE FUNCTION rchat_retire_app_links()",
    "DROP TRIGGER IF EXISTS app_link_role ON roles",
    "CREATE TRIGGER app_link_role AFTER UPDATE OF perms,requires_totp ON roles FOR EACH ROW EXECUTE FUNCTION rchat_retire_app_links()",
    "DROP TRIGGER IF EXISTS app_link_account ON users",
    "CREATE TRIGGER app_link_account AFTER DELETE OR UPDATE OF suspended_at,totp_at,password_hash ON users FOR EACH ROW EXECUTE FUNCTION rchat_retire_app_links()",
    "DROP TRIGGER IF EXISTS app_link_server ON servers",
    "CREATE TRIGGER app_link_server AFTER UPDATE OF mod_totp,creator ON servers FOR EACH ROW EXECUTE FUNCTION rchat_retire_app_links()",
    "DROP TRIGGER IF EXISTS app_link_ban ON server_bans",
    "CREATE TRIGGER app_link_ban AFTER INSERT OR UPDATE ON server_bans FOR EACH ROW EXECUTE FUNCTION rchat_retire_app_links()",
    "DROP TRIGGER IF EXISTS app_link_timeout ON member_timeouts",
    "CREATE TRIGGER app_link_timeout AFTER INSERT OR UPDATE ON member_timeouts FOR EACH ROW EXECUTE FUNCTION rchat_retire_app_links()",
    "DROP TRIGGER IF EXISTS app_link_grant_loss ON app_grants",
    "CREATE TRIGGER app_link_grant_loss AFTER DELETE ON app_grants FOR EACH ROW EXECUTE FUNCTION rchat_retire_app_links()",
];
