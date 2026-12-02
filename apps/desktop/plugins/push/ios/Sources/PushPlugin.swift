import Foundation
import ObjectiveC
import SwiftRs
import Tauri
import UIKit
import UserNotifications
import WebKit

private struct DeviceArgs: Decodable { let device: String }
private struct DisplayArgs: Decodable { let device: String; let enabled, previews, sound: Bool }
private struct ReadArgs: Decodable { let device: String; let scopes: [String: Int64] }
private struct App: Encodable { let provider: String; let application: String? }
private struct Token: Encodable { let token: String }
private struct Open: Encodable { let device: String?; let path: String? }

private class AppleNotifications: NSObject, UNUserNotificationCenterDelegate {
  static let shared = AppleNotifications()
  weak var web: WKWebView?
  private weak var previous: UNUserNotificationCenterDelegate?
  private var installed = false
  private var sceneInstalled = false
  private var lastOpen: (id: String, date: Date)?
  private var token: String?
  private var enrolling = Set<String>()
  private struct Request { let device: String; let invoke: Invoke }
  private var waiting: [UUID: Request] = [:]
  private var bundle: String? {
    let env = Bundle.main.object(forInfoDictionaryKey: "RChatPushEnvironment") as? String
    return env == "development" || env == "production" ? Bundle.main.bundleIdentifier : nil
  }

  func application() -> String? {
    self.bundle
  }

  func prepareForLaunch() {
    guard self.bundle != nil else { return }
    let center = UNUserNotificationCenter.current()
    if center.delegate !== self {
      self.previous = center.delegate; center.delegate = self
    }
    // The shell owns the scene delegate. Preserve its window and deep-link setup.
    let connect = #selector(UISceneDelegate.scene(_:willConnectTo:options:))
    guard !self.sceneInstalled, let cls = NSClassFromString("TaoSceneDelegate"),
          let method = class_getInstanceMethod(cls, connect) else { return }
    let original = method_getImplementation(method)
    let connected: @convention(block) (
      AnyObject,
      UIScene,
      UISceneSession,
      UIScene.ConnectionOptions
    )
      -> Void = { object, scene, session, options in
        if let response = options.notificationResponse {
          self.open(response)
        }
        typealias Fn = @convention(c) (
          AnyObject,
          Selector,
          UIScene,
          UISceneSession,
          UIScene.ConnectionOptions
        ) -> Void
        unsafeBitCast(original, to: Fn.self)(object, connect, scene, session, options)
      }
    method_setImplementation(method, imp_implementationWithBlock(connected))
    self.sceneInstalled = true
  }

  func attach() {
    guard self.bundle != nil else { return }
    self.prepareForLaunch()
    guard !self.installed, let delegate = UIApplication.shared.delegate,
          let cls = object_getClass(delegate) else { return }
    self.installed = true
    let success =
      NSSelectorFromString("application:didRegisterForRemoteNotificationsWithDeviceToken:")
    let prior = class_getInstanceMethod(cls, success).map(method_getImplementation)
    let received: @convention(block) (AnyObject, UIApplication, NSData)
      -> Void = { object, app, data in
        if let original = prior {
          typealias Fn = @convention(c) (AnyObject, Selector, UIApplication, NSData) -> Void
          unsafeBitCast(original, to: Fn.self)(object, success, app, data)
        }
        let value = (data as Data).map { String(format: "%02x", $0) }.joined()
        DispatchQueue.main.async { self.received(value) }
      }
    class_replaceMethod(cls, success, imp_implementationWithBlock(received), "v@:@@")
    let fail = NSSelectorFromString("application:didFailToRegisterForRemoteNotificationsWithError:")
    let priorFailure = class_getInstanceMethod(cls, fail).map(method_getImplementation)
    let failed: @convention(block) (AnyObject, UIApplication, NSError)
      -> Void = { object, app, error in
        if let original = priorFailure {
          typealias Fn = @convention(c) (AnyObject, Selector, UIApplication, NSError) -> Void
          unsafeBitCast(original, to: Fn.self)(object, fail, app, error)
        }
        DispatchQueue.main.async { self.received(nil) }
      }
    class_replaceMethod(cls, fail, imp_implementationWithBlock(failed), "v@:@@")
  }

  func request(_ invoke: Invoke, device: String) {
    self.attach()
    guard self.bundle != nil,
          self.installed
    else { invoke.reject("This iOS application has no configured push entitlement."); return }
    guard PushState.valid(device) else { invoke.reject("Invalid notification device."); return }
    self.enrolling.insert(device)
    let id = UUID(); waiting[id] = Request(device: device, invoke: invoke)
    UIApplication.shared.registerForRemoteNotifications()
    DispatchQueue.main.asyncAfter(deadline: .now() + 20) { [weak self] in
      guard let self = self, let request = self.waiting.removeValue(forKey: id) else { return }
      self.finish(request.device)
      request.invoke.reject("Apple did not issue a notification token in time.")
    }
  }

  private func received(_ value: String?) {
    let old = self.token; self.token = value
    let requests = Array(waiting.values); self.waiting.removeAll()
    for r in requests {
      if let value = value, !value.isEmpty {
        r.invoke.resolve(Token(token: value))
      } else {
        self.finish(r.device); r.invoke
          .reject("Apple could not register this device for notifications.")
      }
    }
    if let old = old, let value = value, old != value {
      self.signal("rchat-native-push-renew")
    }
  }

  private func signal(_ event: String) {
    self.web?.evaluateJavaScript("window.dispatchEvent(new Event('" + event + "'))")
  }

  private func open(_ response: UNNotificationResponse) {
    let notice = response.notification
    guard response.actionIdentifier == UNNotificationDefaultActionIdentifier,
          notice.request.trigger is UNPushNotificationTrigger,
          self.lastOpen?.id != notice.request.identifier || self.lastOpen?.date != notice.date
    else { return }
    self.lastOpen = (notice.request.identifier, notice.date)
    PushState.accept(notice.request.content.userInfo)
    self.signal("rchat-native-push-open")
  }

  func finish(_ device: String) {
    self.enrolling.remove(device)
    if self.enrolling.isEmpty, !PushState.hasDevices,
       self.bundle != nil,
       UIApplication.shared
         .isRegisteredForRemoteNotifications
    {
      UIApplication.shared.unregisterForRemoteNotifications(); self.token = nil
    }
  }

  func userNotificationCenter(
    _ center: UNUserNotificationCenter,
    willPresent notification: UNNotification,
    withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
  ) {
    if notification.request.trigger is UNPushNotificationTrigger {
      completionHandler([]); return
    }
    if let target = previous,
       target
         .responds(to: #selector(UNUserNotificationCenterDelegate
             .userNotificationCenter(_:willPresent:withCompletionHandler:)))
    {
      target.userNotificationCenter?(
        center,
        willPresent: notification,
        withCompletionHandler: completionHandler
      )
    } else {
      completionHandler([])
    }
  }

  func userNotificationCenter(
    _ center: UNUserNotificationCenter,
    didReceive response: UNNotificationResponse,
    withCompletionHandler completionHandler: @escaping () -> Void
  ) {
    if response.notification.request.trigger is UNPushNotificationTrigger {
      DispatchQueue.main.async {
        self.open(response)
        completionHandler()
      }
      return
    }
    if let target = previous,
       target
         .responds(to: #selector(UNUserNotificationCenterDelegate
             .userNotificationCenter(_:didReceive:withCompletionHandler:)))
    {
      target.userNotificationCenter?(
        center,
        didReceive: response,
        withCompletionHandler: completionHandler
      )
    } else {
      completionHandler()
    }
  }
}

class PushPlugin: Plugin {
  private var active: NSObjectProtocol?
  override func load(webview: WKWebView) {
    let driver = AppleNotifications.shared
    driver.web = webview
    DispatchQueue.main.async { driver.attach() }
    self.active = NotificationCenter.default.addObserver(
      forName: UIApplication.didBecomeActiveNotification,
      object: nil,
      queue: .main
    ) { _ in driver.attach() }
  }

  deinit {
    if let active = active {
      NotificationCenter.default.removeObserver(active)
    }
  }

  @objc func application(_ invoke: Invoke) {
    invoke.resolve(App(
      provider: "apns",
      application: AppleNotifications.shared.application()
    ))
  }

  @objc func token(_ invoke: Invoke) throws {
    let device = try invoke.parseArgs(DeviceArgs.self).device
    DispatchQueue.main.async { AppleNotifications.shared.request(invoke, device: device) }
  }

  @objc func display(_ invoke: Invoke) throws {
    let args = try invoke.parseArgs(DisplayArgs.self)
    DispatchQueue.main.async {
      guard PushState.save(
        args.device,
        enabled: args.enabled,
        previews: args.previews,
        sound: args.sound
      ) else {
        invoke.reject("Could not save notification settings."); return
      }
      AppleNotifications.shared.finish(args.device)
      invoke.resolve()
    }
  }

  @objc func read(_ invoke: Invoke) throws {
    let args = try invoke.parseArgs(ReadArgs.self); PushState.read(
      args.device,
      scopes: args.scopes
    ); invoke.resolve()
  }

  @objc func takeOpen(_ invoke: Invoke) {
    DispatchQueue.main.async { let open = PushState.take(); invoke.resolve(Open(
      device: open["device"],
      path: open["path"]
    )) }
  }
}

@_cdecl("init_plugin_rchat_push")
func initPlugin() -> Plugin {
  // Install before UIKit finishes launching, including launches without a webview yet.
  AppleNotifications.shared.prepareForLaunch()
  return PushPlugin()
}
