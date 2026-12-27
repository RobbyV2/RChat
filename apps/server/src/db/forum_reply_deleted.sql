UPDATE forum_posts SET
    answer_id = CASE WHEN answer_id = OLD.id THEN NULL ELSE answer_id END,
    answered_by = CASE WHEN answer_id = OLD.id THEN NULL ELSE answered_by END,
    reply_count = CASE WHEN reply_count > 0 THEN reply_count - 1 ELSE 0 END,
    last_reply_id = CASE WHEN last_reply_id = OLD.id THEN
        COALESCE((SELECT MAX(id) FROM messages WHERE thread_root_id = OLD.thread_root_id), 0)
        ELSE last_reply_id END,
    last_activity_at = CASE WHEN last_reply_id = OLD.id THEN
        COALESCE((SELECT m.created_at FROM messages m WHERE m.thread_root_id = OLD.thread_root_id ORDER BY m.id DESC LIMIT 1), created_at)
        ELSE last_activity_at END
WHERE message_id = OLD.thread_root_id;
