import AVFoundation
import AuthenticationServices
import Flutter
import Security
import UIKit
import WebKit

@main
@objc class AppDelegate: FlutterAppDelegate, FlutterImplicitEngineDelegate,
  ASWebAuthenticationPresentationContextProviding
{
  private let channelName = "dev.openmusic.openMusic/ios_native"
  private let keychainService = "dev.openmusic.openMusic.tokens"

  private var nativeChannel: FlutterMethodChannel?
  private var activeAuthSession: ASWebAuthenticationSession?
  private var audioObserversRegistered = false

  override func application(
    _ application: UIApplication,
    didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
  ) -> Bool {
    configurePlaybackAudioSession()
    registerAudioSessionObservers()
    return super.application(application, didFinishLaunchingWithOptions: launchOptions)
  }

  func didInitializeImplicitFlutterEngine(_ engineBridge: FlutterImplicitEngineBridge) {
    GeneratedPluginRegistrant.register(with: engineBridge.pluginRegistry)

    engineBridge.applicationRegistrar.register(
      OpenMusicYouTubeViewFactory(),
      withId: "dev.openmusic.openMusic/youtube_player_view"
    )

    let channel = FlutterMethodChannel(
      name: channelName,
      binaryMessenger: engineBridge.applicationRegistrar.messenger()
    )
    nativeChannel = channel

    channel.setMethodCallHandler { [weak self] call, result in
      guard let self = self else {
        result(FlutterError(code: "DEALLOCATED", message: "AppDelegate unavailable", details: nil))
        return
      }
      self.handleMethodCall(call, result: result)
    }
  }

  // MARK: - MethodChannel Dispatch

  private func handleMethodCall(_ call: FlutterMethodCall, result: @escaping FlutterResult) {
    switch call.method {
    case "authenticateOAuth":
      guard
        let args = call.arguments as? [String: Any],
        let urlString = args["url"] as? String,
        let authURL = URL(string: urlString),
        let callbackScheme = args["callbackUrlScheme"] as? String,
        !callbackScheme.isEmpty
      else {
        result(
          FlutterError(
            code: "INVALID_ARGS",
            message: "authenticateOAuth requires non-empty url and callbackUrlScheme",
            details: nil
          )
        )
        return
      }
      startWebAuthSession(url: authURL, callbackScheme: callbackScheme, result: result)

    case "keychainRead":
      guard
        let args = call.arguments as? [String: Any],
        let account = args["account"] as? String,
        !account.isEmpty
      else {
        result(FlutterError(code: "INVALID_ARGS", message: "keychainRead requires account", details: nil))
        return
      }
      do {
        let value = try readKeychainString(account: account)
        result(value)
      } catch {
        result(FlutterError(code: "KEYCHAIN_READ_ERROR", message: error.localizedDescription, details: nil))
      }

    case "keychainWrite":
      guard
        let args = call.arguments as? [String: Any],
        let account = args["account"] as? String,
        let value = args["value"] as? String,
        !account.isEmpty
      else {
        result(
          FlutterError(
            code: "INVALID_ARGS",
            message: "keychainWrite requires account and value",
            details: nil
          )
        )
        return
      }
      do {
        try writeKeychainString(account: account, value: value)
        result(nil)
      } catch {
        result(FlutterError(code: "KEYCHAIN_WRITE_ERROR", message: error.localizedDescription, details: nil))
      }

    case "configureAudioSession":
      configurePlaybackAudioSession()
      result(nil)

    case "loadYouTubePlayer":
      guard
        let args = call.arguments as? [String: Any],
        let urlString = args["url"] as? String,
        let playerURL = URL(string: urlString)
      else {
        result(
          FlutterError(
            code: "INVALID_ARGS",
            message: "loadYouTubePlayer requires a valid url",
            details: nil
          )
        )
        return
      }
      configurePlaybackAudioSession()
      OpenMusicYouTubeWebViewManager.shared.load(url: playerURL)
      result(nil)

    case "unloadYouTubePlayer":
      OpenMusicYouTubeWebViewManager.shared.unload()
      result(nil)

    default:
      result(FlutterMethodNotImplemented)
    }
  }

  // MARK: - ASWebAuthenticationSession (One-Tap iOS OAuth)

  private func startWebAuthSession(
    url: URL,
    callbackScheme: String,
    result: @escaping FlutterResult
  ) {
    DispatchQueue.main.async { [weak self] in
      guard let self = self else { return }

      self.activeAuthSession?.cancel()
      self.activeAuthSession = nil

      let session = ASWebAuthenticationSession(
        url: url,
        callbackURLScheme: callbackScheme
      ) { [weak self] callbackURL, error in
        DispatchQueue.main.async {
          self?.activeAuthSession = nil

          if let authError = error as? ASWebAuthenticationSessionError,
            authError.code == .canceledLogin
          {
            result(
              FlutterError(
                code: "CANCELED",
                message: "User canceled OAuth sign-in",
                details: nil
              )
            )
            return
          }

          if let error = error {
            result(
              FlutterError(
                code: "AUTH_ERROR",
                message: error.localizedDescription,
                details: nil
              )
            )
            return
          }

          guard let callbackURL = callbackURL else {
            result(
              FlutterError(
                code: "AUTH_ERROR",
                message: "Missing OAuth callback URL",
                details: nil
              )
            )
            return
          }

          result(callbackURL.absoluteString)
        }
      }

      session.presentationContextProvider = self
      // Keep Safari cookies so Google/OneDrive/Dropbox account selection is one tap.
      session.prefersEphemeralWebBrowserSession = false
      self.activeAuthSession = session

      if !session.start() {
        self.activeAuthSession = nil
        result(
          FlutterError(
            code: "AUTH_START_FAILED",
            message: "Failed to start ASWebAuthenticationSession",
            details: nil
          )
        )
      }
    }
  }

  func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
    let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
    let activeScene = scenes.first { $0.activationState == .foregroundActive } ?? scenes.first

    if let keyWindow = activeScene?.windows.first(where: { $0.isKeyWindow }) {
      return keyWindow
    }
    if let firstWindow = activeScene?.windows.first {
      return firstWindow
    }
    return ASPresentationAnchor()
  }

  // MARK: - AVAudioSession (Background & Lock-Screen Lossless Playback)

  private func configurePlaybackAudioSession() {
    let session = AVAudioSession.sharedInstance()
    do {
      try session.setCategory(.playback, mode: .default, options: [])
      try session.setActive(true)
    } catch {
      NSLog("[OpenMusic] Failed to configure AVAudioSession: %@", error.localizedDescription)
    }
  }

  private func registerAudioSessionObservers() {
    guard !audioObserversRegistered else { return }
    audioObserversRegistered = true

    NotificationCenter.default.addObserver(
      self,
      selector: #selector(handleAudioSessionInterruption(_:)),
      name: AVAudioSession.interruptionNotification,
      object: AVAudioSession.sharedInstance()
    )
    NotificationCenter.default.addObserver(
      self,
      selector: #selector(handleAudioSessionRouteChange(_:)),
      name: AVAudioSession.routeChangeNotification,
      object: AVAudioSession.sharedInstance()
    )
  }

  @objc private func handleAudioSessionInterruption(_ notification: Notification) {
    guard
      let userInfo = notification.userInfo,
      let typeValue = userInfo[AVAudioSessionInterruptionTypeKey] as? UInt,
      let type = AVAudioSession.InterruptionType(rawValue: typeValue)
    else {
      return
    }

    switch type {
    case .began:
      DispatchQueue.main.async { [weak self] in
        self?.nativeChannel?.invokeMethod("onAudioInterruptionBegan", arguments: nil)
      }
    case .ended:
      if let optionsValue = userInfo[AVAudioSessionInterruptionOptionKey] as? UInt {
        let options = AVAudioSession.InterruptionOptions(rawValue: optionsValue)
        if options.contains(.shouldResume) {
          configurePlaybackAudioSession()
        }
      }
    @unknown default:
      break
    }
  }

  @objc private func handleAudioSessionRouteChange(_ notification: Notification) {
    guard
      let userInfo = notification.userInfo,
      let reasonValue = userInfo[AVAudioSessionRouteChangeReasonKey] as? UInt,
      let reason = AVAudioSession.RouteChangeReason(rawValue: reasonValue)
    else {
      return
    }

    if reason == .oldDeviceUnavailable {
      DispatchQueue.main.async { [weak self] in
        self?.nativeChannel?.invokeMethod("onAudioRouteUnavailable", arguments: nil)
      }
    }
  }

  // MARK: - iOS Keychain (Encrypted Token Vault)

  private func readKeychainString(account: String) throws -> String? {
    let query: [String: Any] = [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: keychainService,
      kSecAttrAccount as String: account,
      kSecReturnData as String: true,
      kSecMatchLimit as String: kSecMatchLimitOne,
    ]
    var item: CFTypeRef?
    let status = SecItemCopyMatching(query as CFDictionary, &item)
    if status == errSecItemNotFound {
      return nil
    }
    guard status == errSecSuccess, let data = item as? Data else {
      throw NSError(
        domain: NSOSStatusErrorDomain,
        code: Int(status),
        userInfo: [NSLocalizedDescriptionKey: "Keychain read failed (OSStatus \(status))"]
      )
    }
    return String(data: data, encoding: .utf8)
  }

  private func writeKeychainString(account: String, value: String) throws {
    let baseQuery: [String: Any] = [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: keychainService,
      kSecAttrAccount as String: account,
    ]
    SecItemDelete(baseQuery as CFDictionary)

    if value.isEmpty {
      return
    }

    guard let data = value.data(using: .utf8) else {
      throw NSError(
        domain: "OpenMusicKeychain",
        code: -1,
        userInfo: [NSLocalizedDescriptionKey: "Failed to encode token payload as UTF-8"]
      )
    }

    var addQuery = baseQuery
    addQuery[kSecValueData as String] = data
    addQuery[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly

    let status = SecItemAdd(addQuery as CFDictionary, nil)
    guard status == errSecSuccess else {
      throw NSError(
        domain: NSOSStatusErrorDomain,
        code: Int(status),
        userInfo: [NSLocalizedDescriptionKey: "Keychain write failed (OSStatus \(status))"]
      )
    }
  }
}

// MARK: - Persistent Native WKWebView for Official YouTube IFrame Player

private final class OpenMusicYouTubeWebViewManager {
  static let shared = OpenMusicYouTubeWebViewManager()

  private var webView: WKWebView?
  private weak var mountedContainer: UIView?
  private var parkedHostView: UIView?

  private init() {}

  private func ensureWebViewOnMain() -> WKWebView {
    if let existing = webView {
      return existing
    }
    let config = WKWebViewConfiguration()
    config.allowsInlineMediaPlayback = true
    config.mediaTypesRequiringUserActionForPlayback = []
    config.allowsPictureInPictureMediaPlayback = true

    let view = WKWebView(frame: CGRect(x: 0, y: 0, width: 320, height: 180), configuration: config)
    view.isOpaque = false
    view.backgroundColor = .black
    view.scrollView.backgroundColor = .black
    view.scrollView.isScrollEnabled = false
    view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
    webView = view
    return view
  }

  func load(url: URL) {
    DispatchQueue.main.async {
      let wv = self.ensureWebViewOnMain()
      if self.mountedContainer == nil {
        self.parkInBackgroundWindow(wv)
      }
      wv.load(URLRequest(url: url))
    }
  }

  func unload() {
    DispatchQueue.main.async {
      self.webView?.load(URLRequest(url: URL(string: "about:blank")!))
    }
  }

  func attach(to container: UIView) {
    DispatchQueue.main.async {
      let wv = self.ensureWebViewOnMain()
      self.mountedContainer = container
      wv.removeFromSuperview()
      wv.frame = container.bounds
      wv.alpha = 1.0
      wv.isUserInteractionEnabled = true
      container.addSubview(wv)
    }
  }

  func detach(from container: UIView) {
    DispatchQueue.main.async {
      guard self.mountedContainer === container, let wv = self.webView else { return }
      self.mountedContainer = nil
      self.parkInBackgroundWindow(wv)
    }
  }

  private func parkInBackgroundWindow(_ wv: WKWebView) {
    let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
    let activeScene = scenes.first { $0.activationState == .foregroundActive } ?? scenes.first
    guard let window = activeScene?.windows.first(where: { $0.isKeyWindow }) ?? activeScene?.windows.first else {
      return
    }
    let host: UIView
    if let existing = parkedHostView, existing.superview === window {
      host = existing
    } else {
      let newHost = UIView(frame: CGRect(x: 0, y: 0, width: 320, height: 180))
      newHost.alpha = 0.01
      newHost.isUserInteractionEnabled = false
      window.insertSubview(newHost, at: 0)
      parkedHostView = newHost
      host = newHost
    }
    wv.removeFromSuperview()
    wv.frame = host.bounds
    wv.alpha = 1.0
    wv.isUserInteractionEnabled = false
    host.addSubview(wv)
  }
}

private final class OpenMusicYouTubePlatformView: NSObject, FlutterPlatformView {
  private let container: UIView

  init(frame: CGRect) {
    self.container = UIView(frame: frame.isEmpty ? CGRect(x: 0, y: 0, width: 320, height: 180) : frame)
    self.container.backgroundColor = .black
    super.init()
    OpenMusicYouTubeWebViewManager.shared.attach(to: container)
  }

  deinit {
    OpenMusicYouTubeWebViewManager.shared.detach(from: container)
  }

  func view() -> UIView {
    return container
  }
}

private final class OpenMusicYouTubeViewFactory: NSObject, FlutterPlatformViewFactory {
  func create(
    withFrame frame: CGRect,
    viewIdentifier viewId: Int64,
    arguments args: Any?
  ) -> FlutterPlatformView {
    return OpenMusicYouTubePlatformView(frame: frame)
  }

  func createArgsCodec() -> FlutterMessageCodec & NSObjectProtocol {
    return FlutterStandardMessageCodec.sharedInstance()
  }
}
