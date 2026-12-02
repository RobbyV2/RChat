import Foundation
import UserNotifications

enum PushState {
  static var group: String {
    return Bundle.main.object(forInfoDictionaryKey: "RChatPushGroup") as? String ?? "group.io.github.robbyv2.rchat"
  }

  private static var prefs: UserDefaults? {
    UserDefaults(suiteName: group)
  }

  private static func key(_ id: String) -> String? {
    guard id.utf8.count == 32,
          id.utf8.allSatisfy({ (48 ... 57).contains($0) || (97 ... 102).contains($0) })
    else { return nil }
    return "remote/device/" + id
  }

  static func valid(_ id: String) -> Bool {
    key(id) != nil
  }

  static func settings(_ id: String) -> [String: Bool]? {
    guard let slot = key(id) else { return nil }
    return prefs?.dictionary(forKey: slot) as? [String: Bool]
  }

  static func save(_ id: String, enabled: Bool, previews: Bool, sound: Bool) -> Bool {
    guard let slot = key(id), let prefs = prefs else { return false }
    if enabled {
      prefs.set(["previews": previews, "sound": sound], forKey: slot)
    } else {
      prefs.removeObject(forKey: slot)
      let center = UNUserNotificationCenter.current()
      center.getDeliveredNotifications { all in
        center.removeDeliveredNotifications(withIdentifiers: all.filter {
          $0.request.content.userInfo["rchat_device"] as? String == id
        }.map { $0.request.identifier })
      }
    }
    return true
  }

  static var hasDevices: Bool {
    return prefs?.dictionaryRepresentation().keys
      .contains(where: { $0.hasPrefix("remote/device/") }) == true
  }

  static func accept(_ info: [AnyHashable: Any]) {
    guard let id = info["rchat_device"] as? String, settings(id) != nil,
          let path = info["rchat_path"] as? String, path.utf8.count <= 1024,
          path.hasPrefix("/"), !path.hasPrefix("//") else { return }
    prefs?.set(["device": id, "path": path], forKey: "remote/open")
  }

  static func take() -> [String: String] {
    let saved = prefs?.dictionary(forKey: "remote/open") as? [String: String]
    prefs?.removeObject(forKey: "remote/open")
    guard let open = saved, let device = open["device"], settings(device) != nil else { return [:] }
    return open
  }

  static func scope(_ path: String) -> (String, Int64)? {
    let parts = path.split(separator: "/").map(String.init)
    var tail: ArraySlice<String>
    var scope: String
    if parts.count >= 4, parts[0] == "s", let id = Int64(parts[2]), id > 0 {
      scope = "c" + String(id); tail = parts.dropFirst(3)
    } else if parts.count >= 3, parts[0] == "dm", let id = Int64(parts[1]), id > 0 {
      scope = "d" + String(id); tail = parts.dropFirst(2)
    } else {
      return nil
    }
    if tail.count == 3, tail.first == "t", let id = Int64(tail[tail.index(after: tail.startIndex)]),
       id > 0
    {
      scope = "t" + String(id); tail = tail.dropFirst(2)
    }
    guard tail.count == 1, let last = tail.first, let message = Int64(last),
          message > 0 else { return nil }
    return (scope, message)
  }

  static func read(_ device: String, scopes: [String: Int64]) {
    guard key(device) != nil, !scopes.isEmpty else { return }
    let center = UNUserNotificationCenter.current()
    center.getDeliveredNotifications { all in
      let seen = all.filter { n in
        let info = n.request.content.userInfo
        guard info["rchat_device"] as? String == device, let tag = info["rchat_tag"] as? String,
              tag.hasPrefix("message-"), let path = info["rchat_path"] as? String,
              let (key, id) = scope(path), let mark = scopes[key] else { return false }
        return id <= mark
      }
      center.removeDeliveredNotifications(withIdentifiers: seen.map { $0.request.identifier })
    }
  }
}
