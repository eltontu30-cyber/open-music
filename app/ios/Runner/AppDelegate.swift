import AVFoundation
import AVKit
import AuthenticationServices
import Flutter
import MediaPlayer
import Network
import Security
import UIKit

@main
@objc class AppDelegate: FlutterAppDelegate, FlutterImplicitEngineDelegate,
  ASWebAuthenticationPresentationContextProviding
{
  private let channelName = "dev.openmusic.openMusic/ios_native"
  private let keychainService = "dev.openmusic.openMusic.tokens"

  private var nativeChannel: FlutterMethodChannel?
  private var activeAuthSession: ASWebAuthenticationSession?
  private var audioObserversRegistered = false
  private var outputVolumeObserver: NSKeyValueObservation?
  private var hiddenVolumeView: MPVolumeView?
  private var hiddenRoutePickerView: AVRoutePickerView?
  private var pathMonitor: NWPathMonitor?
  private let pathMonitorQueue = DispatchQueue(label: "dev.openmusic.network_monitor")
  private let networkStateLock = NSLock()
  private var _currentNetworkState: String = "wifi"

  override func application(
    _ application: UIApplication,
    didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
  ) -> Bool {
    configurePlaybackAudioSession()
    registerAudioSessionObservers()
    startNetworkMonitor()
    return super.application(application, didFinishLaunchingWithOptions: launchOptions)
  }

  func didInitializeImplicitFlutterEngine(_ engineBridge: FlutterImplicitEngineBridge) {
    GeneratedPluginRegistrant.register(with: engineBridge.pluginRegistry)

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
      startObservingOutputVolume()
      result(nil)

    case "getSystemVolume":
      result(Double(AVAudioSession.sharedInstance().outputVolume))

    case "setSystemVolume":
      guard
        let args = call.arguments as? [String: Any],
        let volume = (args["volume"] as? NSNumber)?.doubleValue
      else {
        result(
          FlutterError(
            code: "INVALID_ARGS",
            message: "setSystemVolume requires numeric volume",
            details: nil
          )
        )
        return
      }
      setSystemVolume(Float(volume))
      result(nil)

    case "getAudioRoute":
      result(currentAudioRoutePayload())

    case "showAudioRoutePicker":
      DispatchQueue.main.async { [weak self] in
        let shown = self?.presentAudioRoutePicker() ?? false
        result(shown)
      }

    case "getNetworkState":
      result(readNetworkState())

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

  private func activeKeyWindow() -> UIWindow? {
    let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
    let activeScene = scenes.first { $0.activationState == .foregroundActive } ?? scenes.first
    return activeScene?.windows.first(where: { $0.isKeyWindow }) ?? activeScene?.windows.first
  }

  func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
    return activeKeyWindow() ?? ASPresentationAnchor()
  }

  // MARK: - AVAudioSession, AirPods & System Volume Sync

  private func configurePlaybackAudioSession() {
    let session = AVAudioSession.sharedInstance()
    do {
      // .longFormAudio enables AirPods Automatic Switching, AirPlay 2 handoff,
      // and Bluetooth A2DP high-quality stereo playback (never HFP telephony mono).
      try session.setCategory(
        .playback,
        mode: .default,
        policy: .longFormAudio,
        options: []
      )
      try session.setActive(true)
    } catch {
      do {
        try session.setCategory(.playback, mode: .default, options: [])
        try session.setActive(true)
      } catch {
        NSLog("[OpenMusic] Failed to configure AVAudioSession: %@", error.localizedDescription)
      }
    }
  }

  private func registerAudioSessionObservers() {
    guard !audioObserversRegistered else { return }
    audioObserversRegistered = true

    let session = AVAudioSession.sharedInstance()
    NotificationCenter.default.addObserver(
      self,
      selector: #selector(handleAudioSessionInterruption(_:)),
      name: AVAudioSession.interruptionNotification,
      object: session
    )
    NotificationCenter.default.addObserver(
      self,
      selector: #selector(handleAudioSessionRouteChange(_:)),
      name: AVAudioSession.routeChangeNotification,
      object: session
    )
    NotificationCenter.default.addObserver(
      self,
      selector: #selector(handleMediaServicesWereReset(_:)),
      name: AVAudioSession.mediaServicesWereResetNotification,
      object: session
    )
    NotificationCenter.default.addObserver(
      self,
      selector: #selector(handleApplicationDidBecomeActive(_:)),
      name: UIApplication.didBecomeActiveNotification,
      object: nil
    )

    startObservingOutputVolume()
  }

  private func startObservingOutputVolume() {
    outputVolumeObserver?.invalidate()
    let session = AVAudioSession.sharedInstance()
    outputVolumeObserver = session.observe(\.outputVolume, options: [.initial, .new]) {
      [weak self] session, change in
      let vol = change.newValue ?? session.outputVolume
      self?.emitSystemVolume(vol)
    }
  }

  private func emitSystemVolume(_ volume: Float) {
    let clamped = Double(max(0.0, min(1.0, volume)))
    DispatchQueue.main.async { [weak self] in
      self?.nativeChannel?.invokeMethod("onSystemVolumeChanged", arguments: clamped)
    }
  }

  private func emitAudioRouteChanged() {
    let route = currentAudioRoutePayload()
    let volume = Double(max(0.0, min(1.0, AVAudioSession.sharedInstance().outputVolume)))
    DispatchQueue.main.async { [weak self] in
      self?.nativeChannel?.invokeMethod(
        "onAudioRouteChanged",
        arguments: [
          "route": route,
          "volume": volume,
        ]
      )
    }
  }

  private func ensureHiddenVolumeView() -> MPVolumeView {
    if let existing = hiddenVolumeView {
      if existing.superview == nil, let window = activeKeyWindow() {
        window.addSubview(existing)
      }
      return existing
    }
    let volumeView = MPVolumeView(frame: CGRect(x: -2000, y: -2000, width: 120, height: 40))
    // Keep hidden so native iOS volume HUD continues showing on AirPods stem swipes & side buttons.
    volumeView.isHidden = true
    volumeView.isUserInteractionEnabled = false
    if let window = activeKeyWindow() {
      window.addSubview(volumeView)
    }
    hiddenVolumeView = volumeView
    return volumeView
  }

  private func setSystemVolume(_ volume: Float) {
    let clamped = max(0.0, min(1.0, volume))
    DispatchQueue.main.async { [weak self] in
      guard let self = self else { return }
      let volumeView = self.ensureHiddenVolumeView()
      guard let slider = volumeView.subviews.first(where: { $0 is UISlider }) as? UISlider else {
        return
      }
      slider.setValue(clamped, animated: false)
      slider.sendActions(for: .valueChanged)
      slider.sendActions(for: .touchUpInside)
    }
  }

  private func presentAudioRoutePicker() -> Bool {
    guard let window = activeKeyWindow() else { return false }
    let picker: AVRoutePickerView
    if let existing = hiddenRoutePickerView {
      picker = existing
      if picker.superview == nil {
        window.addSubview(picker)
      }
    } else {
      picker = AVRoutePickerView(frame: CGRect(x: -2000, y: -2000, width: 44, height: 44))
      picker.isHidden = true
      picker.prioritizesVideoDevices = false
      window.addSubview(picker)
      hiddenRoutePickerView = picker
    }
    guard let button = picker.subviews.first(where: { $0 is UIButton }) as? UIButton else {
      return false
    }
    button.sendActions(for: .touchUpInside)
    return true
  }

  private func currentAudioRoutePayload() -> [String: Any] {
    let session = AVAudioSession.sharedInstance()
    guard let output = session.currentRoute.outputs.first else {
      return [
        "name": "iPhone",
        "type": "speaker",
        "isExternal": false,
        "isBluetooth": false,
        "isAirPods": false,
      ]
    }

    let portName = output.portName
    let lowerName = portName.lowercased()
    let isAirPods = lowerName.contains("airpods")
    let mappedType: String
    var isExternal = false
    var isBluetooth = false

    switch output.portType {
    case .bluetoothA2DP, .bluetoothLE, .bluetoothHFP:
      isExternal = true
      isBluetooth = true
      mappedType = isAirPods ? "airpods" : "bluetooth"
    case .headphones:
      isExternal = true
      mappedType = "headphones"
    case .airPlay:
      isExternal = true
      mappedType = "airplay"
    case .usbAudio:
      isExternal = true
      mappedType = "usb_audio"
    case .carAudio:
      isExternal = true
      mappedType = "car_audio"
    case .builtInSpeaker, .builtInReceiver:
      mappedType = "speaker"
    default:
      isExternal = output.portType != .builtInSpeaker && output.portType != .builtInReceiver
      mappedType = isAirPods ? "airpods" : "unknown"
    }

    return [
      "name": portName,
      "type": mappedType,
      "isExternal": isExternal,
      "isBluetooth": isBluetooth,
      "isAirPods": isAirPods,
    ]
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
      if let reasonRaw = userInfo[AVAudioSessionInterruptionReasonKey] as? UInt,
        AVAudioSession.InterruptionReason(rawValue: reasonRaw) == .appWasSuspended
      {
        return
      }
      DispatchQueue.main.async { [weak self] in
        self?.nativeChannel?.invokeMethod("onAudioInterruptionBegan", arguments: nil)
      }
    case .ended:
      var shouldResume = false
      if let optionsValue = userInfo[AVAudioSessionInterruptionOptionKey] as? UInt {
        let options = AVAudioSession.InterruptionOptions(rawValue: optionsValue)
        shouldResume = options.contains(.shouldResume)
      }
      if shouldResume {
        configurePlaybackAudioSession()
      }
      DispatchQueue.main.async { [weak self] in
        self?.nativeChannel?.invokeMethod(
          "onAudioInterruptionEnded",
          arguments: ["shouldResume": shouldResume]
        )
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

    // iOS tracks system volume independently per output device (Speaker vs AirPods vs Headphones).
    emitAudioRouteChanged()
  }

  @objc private func handleMediaServicesWereReset(_ notification: Notification) {
    configurePlaybackAudioSession()
    startObservingOutputVolume()
    DispatchQueue.main.async { [weak self] in
      self?.nativeChannel?.invokeMethod("onAudioMediaServicesReset", arguments: nil)
    }
    emitAudioRouteChanged()
  }

  @objc private func handleApplicationDidBecomeActive(_ notification: Notification) {
    _ = ensureHiddenVolumeView()
    emitAudioRouteChanged()
  }

  // MARK: - Network Connectivity Monitor (NWPathMonitor)

  private func readNetworkState() -> String {
    networkStateLock.lock()
    defer { networkStateLock.unlock() }
    return _currentNetworkState
  }

  private func updateNetworkStateIfChanged(_ nextState: String) -> Bool {
    networkStateLock.lock()
    defer { networkStateLock.unlock() }
    guard nextState != _currentNetworkState else { return false }
    _currentNetworkState = nextState
    return true
  }

  private func startNetworkMonitor() {
    guard pathMonitor == nil else { return }
    let monitor = NWPathMonitor()
    monitor.pathUpdateHandler = { [weak self] path in
      guard let self = self else { return }
      let nextState: String
      if path.status != .satisfied {
        nextState = "offline"
      } else if path.usesInterfaceType(.wifi) || path.usesInterfaceType(.wiredEthernet) {
        nextState = "wifi"
      } else if path.usesInterfaceType(.cellular) {
        nextState = "cellular"
      } else {
        nextState = "wifi"
      }
      if self.updateNetworkStateIfChanged(nextState) {
        DispatchQueue.main.async { [weak self] in
          self?.nativeChannel?.invokeMethod("onNetworkStateChanged", arguments: nextState)
        }
      }
    }
    monitor.start(queue: pathMonitorQueue)
    pathMonitor = monitor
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
