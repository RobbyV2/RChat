//! Whether the viewer can publish this author's top-level announcement.
pub fn may_publish(author: bool, may_send: bool, moderates: bool) -> bool {
    moderates || (author && may_send)
}
