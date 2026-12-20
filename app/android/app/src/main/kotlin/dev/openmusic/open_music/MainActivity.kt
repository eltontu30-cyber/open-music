package dev.openmusic.open_music

import android.annotation.TargetApi
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioManager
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
  private val mainHandler = Handler(Looper.getMainLooper())

  private val audioManager: AudioManager
    get() = getSystemService(Context.AUDIO_SERVICE) as AudioManager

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
        else -> result.notImplemented()
      }
    }

    registerAudioObservers()
  }

  override fun onResume() {
    super.onResume()
    emitAudioRouteChanged()
  }

  override fun onDestroy() {
    unregisterAudioObservers()
    nativeChannel?.setMethodCallHandler(null)
    nativeChannel = null
    super.onDestroy()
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
