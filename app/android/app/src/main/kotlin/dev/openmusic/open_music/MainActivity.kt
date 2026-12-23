package dev.openmusic.open_music

import android.annotation.TargetApi
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.AudioAttributes
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel
import kotlin.math.roundToInt

class MainActivity : FlutterActivity() {
  private val channelName = "dev.openmusic.openMusic/android_native"
  private val volumeChangedAction = "android.media.VOLUME_CHANGED_ACTION"
  private val extraVolumeStreamType = "android.media.EXTRA_VOLUME_STREAM_TYPE"

  private var nativeChannel: MethodChannel? = null
  private var audioReceiver: BroadcastReceiver? = null
  private var audioDeviceCallback: AudioDeviceCallback? = null
  private var networkCallback: ConnectivityManager.NetworkCallback? = null
  private var audioFocusRequest: AudioFocusRequest? = null
  private var hasAudioFocus: Boolean = false
  private var lostFocusTransiently: Boolean = false
  private var isDucked: Boolean = false
  private var lastNetworkState: String? = null
  private val mainHandler = Handler(Looper.getMainLooper())

  private val audioManager: AudioManager
    get() = getSystemService(Context.AUDIO_SERVICE) as AudioManager

  private val connectivityManager: ConnectivityManager
    get() = getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager

  private val audioFocusChangeListener = AudioManager.OnAudioFocusChangeListener { focusChange ->
    when (focusChange) {
      AudioManager.AUDIOFOCUS_LOSS -> {
        hasAudioFocus = false
        lostFocusTransiently = false
        if (isDucked) {
          isDucked = false
          emitDuckingChanged(ducking = false, volumeScale = 1.0)
        }
        emitAudioInterruptionBegan(permanent = true)
      }
      AudioManager.AUDIOFOCUS_LOSS_TRANSIENT -> {
        lostFocusTransiently = true
        if (isDucked) {
          isDucked = false
          emitDuckingChanged(ducking = false, volumeScale = 1.0)
        }
        emitAudioInterruptionBegan(permanent = false)
      }
      AudioManager.AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK -> {
        isDucked = true
        emitDuckingChanged(ducking = true, volumeScale = 0.25)
      }
      AudioManager.AUDIOFOCUS_GAIN -> {
        hasAudioFocus = true
        if (isDucked) {
          isDucked = false
          emitDuckingChanged(ducking = false, volumeScale = 1.0)
        }
        if (lostFocusTransiently) {
          lostFocusTransiently = false
          emitAudioInterruptionEnded(shouldResume = true)
        }
      }
    }
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)
    // Ensure phone & headphone volume buttons always adjust media volume, even when paused/idle.
    volumeControlStream = AudioManager.STREAM_MUSIC
  }

  override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
    super.configureFlutterEngine(flutterEngine)

    val channel = MethodChannel(flutterEngine.dartExecutor.binaryMessenger, channelName)
    nativeChannel = channel

    channel.setMethodCallHandler { call, result ->
      when (call.method) {
        "getSystemVolume" -> {
          result.success(currentMusicVolume())
        }
        "setSystemVolume" -> {
          val vol = call.argument<Number>("volume")?.toDouble()
          if (vol == null) {
            result.error("INVALID_ARGS", "setSystemVolume requires numeric volume", null)
          } else {
            setMusicVolume(vol)
            result.success(null)
          }
        }
        "getAudioRoute" -> {
          result.success(currentAudioRoutePayload())
        }
        "requestAudioFocus" -> {
          result.success(requestAudioFocus())
        }
        "abandonAudioFocus" -> {
          abandonAudioFocus()
          result.success(null)
        }
        "getNetworkState" -> {
          result.success(currentNetworkState())
        }
        else -> result.notImplemented()
      }
    }

    registerAudioObservers()
    registerNetworkObserver()
  }

  override fun onResume() {
    super.onResume()
    emitAudioRouteChanged()
    emitNetworkStateChanged(force = false)
  }

  override fun onDestroy() {
    abandonAudioFocus()
    unregisterNetworkObserver()
    unregisterAudioObservers()
    nativeChannel?.setMethodCallHandler(null)
    nativeChannel = null
    super.onDestroy()
  }

  private fun requestAudioFocus(): Boolean {
    val result = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
      val attrs = AudioAttributes.Builder()
        .setUsage(AudioAttributes.USAGE_MEDIA)
        .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
        .build()
      val request = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
        .setAudioAttributes(attrs)
        .setAcceptsDelayedFocusGain(false)
        .setOnAudioFocusChangeListener(audioFocusChangeListener, mainHandler)
        .build()
      audioFocusRequest = request
      audioManager.requestAudioFocus(request)
    } else {
      @Suppress("DEPRECATION")
      audioManager.requestAudioFocus(
        audioFocusChangeListener,
        AudioManager.STREAM_MUSIC,
        AudioManager.AUDIOFOCUS_GAIN,
      )
    }
    val granted = result == AudioManager.AUDIOFOCUS_REQUEST_GRANTED
    hasAudioFocus = granted
    if (granted) {
      lostFocusTransiently = false
    }
    return granted
  }

  private fun abandonAudioFocus() {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
      audioFocusRequest?.let { req ->
        audioManager.abandonAudioFocusRequest(req)
      }
      audioFocusRequest = null
    } else {
      @Suppress("DEPRECATION")
      audioManager.abandonAudioFocus(audioFocusChangeListener)
    }
    hasAudioFocus = false
    lostFocusTransiently = false
    isDucked = false
  }

  private fun emitAudioInterruptionBegan(permanent: Boolean) {
    mainHandler.post {
      nativeChannel?.invokeMethod(
        "onAudioInterruptionBegan",
        mapOf("permanent" to permanent),
      )
    }
  }

  private fun emitAudioInterruptionEnded(shouldResume: Boolean) {
    mainHandler.post {
      nativeChannel?.invokeMethod(
        "onAudioInterruptionEnded",
        mapOf("shouldResume" to shouldResume),
      )
    }
  }

  private fun emitDuckingChanged(ducking: Boolean, volumeScale: Double) {
    mainHandler.post {
      nativeChannel?.invokeMethod(
        "onAudioDuckingChanged",
        mapOf(
          "ducking" to ducking,
          "volumeScale" to volumeScale,
        ),
      )
    }
  }

  private fun currentNetworkState(): String {
    try {
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
        val activeNetwork = connectivityManager.activeNetwork ?: return "offline"
        val caps = connectivityManager.getNetworkCapabilities(activeNetwork) ?: return "offline"
        if (!caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)) {
          return "offline"
        }
        return when {
          caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) ||
            caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) -> "wifi"
          caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) -> "cellular"
          else -> "wifi"
        }
      } else {
        @Suppress("DEPRECATION")
        val info = connectivityManager.activeNetworkInfo
        if (info == null || !info.isConnected) return "offline"
        @Suppress("DEPRECATION")
        return when (info.type) {
          ConnectivityManager.TYPE_WIFI,
          ConnectivityManager.TYPE_ETHERNET -> "wifi"
          ConnectivityManager.TYPE_MOBILE -> "cellular"
          else -> "wifi"
        }
      }
    } catch (_: SecurityException) {
      return "wifi"
    }
  }

  private fun emitNetworkStateChanged(force: Boolean = false) {
    val state = currentNetworkState()
    if (!force && state == lastNetworkState) return
    lastNetworkState = state
    mainHandler.post {
      nativeChannel?.invokeMethod("onNetworkStateChanged", state)
    }
  }

  private fun registerNetworkObserver() {
    if (networkCallback != null) return
    val callback = object : ConnectivityManager.NetworkCallback() {
      override fun onAvailable(network: Network) {
        emitNetworkStateChanged(force = false)
      }

      override fun onLost(network: Network) {
        emitNetworkStateChanged(force = false)
      }

      override fun onCapabilitiesChanged(
        network: Network,
        networkCapabilities: NetworkCapabilities,
      ) {
        emitNetworkStateChanged(force = false)
      }

      override fun onUnavailable() {
        emitNetworkStateChanged(force = false)
      }
    }

    try {
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
        connectivityManager.registerDefaultNetworkCallback(callback)
      } else {
        val request = NetworkRequest.Builder()
          .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
          .build()
        connectivityManager.registerNetworkCallback(request, callback)
      }
      networkCallback = callback
      emitNetworkStateChanged(force = true)
    } catch (_: SecurityException) {
      networkCallback = null
    }
  }

  private fun unregisterNetworkObserver() {
    networkCallback?.let { cb ->
      try {
        connectivityManager.unregisterNetworkCallback(cb)
      } catch (_: IllegalArgumentException) {
      }
    }
    networkCallback = null
  }

  private fun currentMusicVolume(): Double {
    val maxVol = audioManager.getStreamMaxVolume(AudioManager.STREAM_MUSIC)
    if (maxVol <= 0) return 1.0
    val curVol = audioManager.getStreamVolume(AudioManager.STREAM_MUSIC)
    return (curVol.toDouble() / maxVol.toDouble()).coerceIn(0.0, 1.0)
  }

  private fun setMusicVolume(volume: Double) {
    val maxVol = audioManager.getStreamMaxVolume(AudioManager.STREAM_MUSIC)
    if (maxVol <= 0) return
    val clamped = volume.coerceIn(0.0, 1.0)
    val target = (clamped * maxVol).roundToInt().coerceIn(0, maxVol)
    audioManager.setStreamVolume(AudioManager.STREAM_MUSIC, target, 0)
  }

  private fun emitSystemVolume() {
    val volume = currentMusicVolume()
    mainHandler.post {
      nativeChannel?.invokeMethod("onSystemVolumeChanged", volume)
    }
  }

  private fun emitAudioRouteChanged() {
    val route = currentAudioRoutePayload()
    val volume = currentMusicVolume()
    mainHandler.post {
      nativeChannel?.invokeMethod(
        "onAudioRouteChanged",
        mapOf(
          "route" to route,
          "volume" to volume,
        ),
      )
    }
  }

  private fun currentAudioRoutePayload(): Map<String, Any> {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
      val outputs = audioManager.getDevices(AudioManager.GET_DEVICES_OUTPUTS)
      val preferred = outputs.firstOrNull { isBluetoothOutput(it) }
        ?: outputs.firstOrNull { isUsbAudioOutput(it) }
        ?: outputs.firstOrNull { isWiredHeadphonesOutput(it) }
        ?: outputs.firstOrNull { it.type == AudioDeviceInfo.TYPE_BUILTIN_SPEAKER }

      if (preferred != null) {
        val rawName = preferred.productName?.toString()?.trim().orEmpty()
        val lowerName = rawName.lowercase()
        val isAirPods = lowerName.contains("airpods")
        return when {
          isBluetoothOutput(preferred) -> mapOf(
            "name" to (rawName.ifEmpty { "蓝牙耳机" }),
            "type" to (if (isAirPods) "airpods" else "bluetooth"),
            "isExternal" to true,
            "isBluetooth" to true,
            "isAirPods" to isAirPods,
          )
          isUsbAudioOutput(preferred) -> mapOf(
            "name" to (rawName.ifEmpty { "USB 音频设备" }),
            "type" to "usb_audio",
            "isExternal" to true,
            "isBluetooth" to false,
            "isAirPods" to false,
          )
          isWiredHeadphonesOutput(preferred) -> mapOf(
            "name" to (rawName.ifEmpty { "有线耳机" }),
            "type" to "headphones",
            "isExternal" to true,
            "isBluetooth" to false,
            "isAirPods" to false,
          )
          else -> mapOf(
            "name" to "手机扬声器",
            "type" to "speaker",
            "isExternal" to false,
            "isBluetooth" to false,
            "isAirPods" to false,
          )
        }
      }
    }

    return mapOf(
      "name" to "手机扬声器",
      "type" to "speaker",
      "isExternal" to false,
      "isBluetooth" to false,
      "isAirPods" to false,
    )
  }

  @TargetApi(Build.VERSION_CODES.M)
  private fun isBluetoothOutput(info: AudioDeviceInfo): Boolean {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.M) return false
    if (info.type == AudioDeviceInfo.TYPE_BLUETOOTH_A2DP ||
      info.type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO
    ) {
      return true
    }
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S &&
      (info.type == AudioDeviceInfo.TYPE_BLE_HEADSET ||
        info.type == AudioDeviceInfo.TYPE_BLE_SPEAKER)
    ) {
      return true
    }
    return false
  }

  @TargetApi(Build.VERSION_CODES.M)
  private fun isUsbAudioOutput(info: AudioDeviceInfo): Boolean {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.M) return false
    if (info.type == AudioDeviceInfo.TYPE_USB_DEVICE ||
      info.type == AudioDeviceInfo.TYPE_USB_ACCESSORY
    ) {
      return true
    }
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
      info.type == AudioDeviceInfo.TYPE_USB_HEADSET
    ) {
      return true
    }
    return false
  }

  @TargetApi(Build.VERSION_CODES.M)
  private fun isWiredHeadphonesOutput(info: AudioDeviceInfo): Boolean {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.M) return false
    return info.type == AudioDeviceInfo.TYPE_WIRED_HEADPHONES ||
      info.type == AudioDeviceInfo.TYPE_WIRED_HEADSET
  }

  private fun registerAudioObservers() {
    if (audioReceiver == null) {
      val receiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
          when (intent?.action) {
            volumeChangedAction -> {
              val streamType = intent.getIntExtra(extraVolumeStreamType, -1)
              if (streamType == AudioManager.STREAM_MUSIC) {
                emitSystemVolume()
              }
            }
            AudioManager.ACTION_AUDIO_BECOMING_NOISY -> {
              mainHandler.post {
                nativeChannel?.invokeMethod("onAudioRouteUnavailable", null)
              }
              emitAudioRouteChanged()
            }
          }
        }
      }
      val filter = IntentFilter().apply {
        addAction(volumeChangedAction)
        addAction(AudioManager.ACTION_AUDIO_BECOMING_NOISY)
      }
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
        registerReceiver(receiver, filter, Context.RECEIVER_EXPORTED)
      } else {
        registerReceiver(receiver, filter)
      }
      audioReceiver = receiver
    }

    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M && audioDeviceCallback == null) {
      val callback = object : AudioDeviceCallback() {
        override fun onAudioDevicesAdded(addedDevices: Array<out AudioDeviceInfo>?) {
          emitAudioRouteChanged()
        }

        override fun onAudioDevicesRemoved(removedDevices: Array<out AudioDeviceInfo>?) {
          emitAudioRouteChanged()
        }
      }
      audioManager.registerAudioDeviceCallback(callback, mainHandler)
      audioDeviceCallback = callback
    }
  }

  private fun unregisterAudioObservers() {
    audioReceiver?.let {
      try {
        unregisterReceiver(it)
      } catch (_: IllegalArgumentException) {
      }
    }
    audioReceiver = null

    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
      audioDeviceCallback?.let {
        audioManager.unregisterAudioDeviceCallback(it)
      }
    }
    audioDeviceCallback = null
  }
}
