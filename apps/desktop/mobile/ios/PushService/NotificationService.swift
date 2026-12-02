import Foundation
import UserNotifications

final class NotificationService: UNNotificationServiceExtension {
  private let lock = NSLock()
  private var handler: ((UNNotificationContent) -> Void)?
  private var fallback: UNNotificationContent?

  override func didReceive(_ request: UNNotificationRequest,
                           withContentHandler contentHandler: @escaping (UNNotificationContent)
                             -> Void) {
    guard let content = request.content.mutableCopy() as? UNMutableNotificationContent else {
      contentHandler(request.content)
      return
    }
    let info = content.userInfo
    let device = info["rchat_device"] as? String
    let choices = device.flatMap { PushState.settings($0) }
    // Only the displayed body may retain an opted-in preview after the service finishes.
    var publicInfo = info
    publicInfo.removeValue(forKey: "rchat_preview")
    content.userInfo = publicInfo
    if choices == nil {
      content.title = "RChat"
      content.body = "New notification"
      content.userInfo = [:]
      content.threadIdentifier = ""
    }
    if choices?["sound"] != true { content.sound = nil }
    lock.lock()
    handler = contentHandler
    fallback = content.copy() as? UNNotificationContent
    lock.unlock()

    if choices?["previews"] == true, let text = info["rchat_preview"] as? String {
      content.body = text
    }
    if let id = device, let path = info["rchat_path"] as? String,
       let (scope, _) = PushState.scope(path), let mark = info["rchat_read_through"] as? NSNumber {
      PushState.read(id, scopes: [scope: mark.int64Value])
    }
    finish(content)
  }

  private func finish(_ content: UNNotificationContent?) {
    lock.lock()
    let deliver = handler
    let notice = content ?? fallback
    handler = nil
    fallback = nil
    lock.unlock()
    if let deliver = deliver, let notice = notice { deliver(notice) }
  }

  override func serviceExtensionTimeWillExpire() {
    finish(nil)
  }
}
