package dev.smartssh.androidhost

import android.Manifest
import android.app.Activity
import android.app.Application
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.webkit.WebView
import androidx.core.content.ContextCompat
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.Permission
import app.tauri.annotation.PermissionCallback
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Channel
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin

@InvokeArg
class RegisterArgs {
  var onEvent: Channel? = null
}

@InvokeArg
class PostArgs {
  var notificationId: Int = 0
  var requestId: String = ""
  var title: String = ""
  var body: String = ""
  var channelName: String = ""
}

@InvokeArg
class CancelArgs {
  var notificationId: Int = 0
}

/**
 * Tauri mobile plugin behind the pending-request notifications (Spec 0119).
 * Rust decides whether and what to show; this plugin posts and cancels the
 * notifications, reports whether the activity is resumed, and reports a tap
 * with the id of its request. Registered from Rust as `pending-requests`.
 */
@TauriPlugin(
  permissions = [Permission(strings = [Manifest.permission.POST_NOTIFICATIONS], alias = "notification")]
)
class PendingRequestsPlugin(private val activity: Activity) : Plugin(activity) {
  private val notifications = PendingRequestNotifications(activity.applicationContext)
  private val prefs by lazy { activity.applicationContext.getSharedPreferences("pending_requests", Context.MODE_PRIVATE) }

  // The plugin is created while the activity starts, so it is in the foreground.
  @Volatile private var resumed = true
  // Bumped on every resume: a post that waited for the permission dialog is
  // dropped when the app has come to the front in the meantime.
  @Volatile private var generation = 0
  @Volatile private var channel: Channel? = null
  @Volatile private var undeliveredTap: String? = null
  private var waitingPost: PostArgs? = null
  private var waitingGeneration = 0

  private fun notificationsGranted(): Boolean =
    Build.VERSION.SDK_INT < 33 ||
      ContextCompat.checkSelfPermission(activity.applicationContext, Manifest.permission.POST_NOTIFICATIONS) ==
        PackageManager.PERMISSION_GRANTED

  override fun load(webView: WebView) {
    // Rust keeps this plugin instance for the life of the process, but Android
    // may recreate the activity (swipe from Recents with a session open, then
    // reopen): the callbacks therefore follow whichever activity of the app is
    // resumed, not only the one this instance was created with. They stay
    // registered for the process lifetime, as Rust keeps using the instance.
    activity.application.registerActivityLifecycleCallbacks(
      object : Application.ActivityLifecycleCallbacks {
        override fun onActivityResumed(a: Activity) {
          resumed = true
          generation++
          notifications.cancelAll()
          // A tap on a notification arrives in the intent of the resumed activity.
          handleIntent(a.intent)
          sendForeground()
        }

        override fun onActivityPaused(a: Activity) {
          resumed = false
          sendForeground()
        }

        override fun onActivityCreated(a: Activity, savedInstanceState: Bundle?) {}
        override fun onActivityStarted(a: Activity) {}
        override fun onActivityStopped(a: Activity) {}
        override fun onActivitySaveInstanceState(a: Activity, outState: Bundle) {}
        override fun onActivityDestroyed(a: Activity) {}
      }
    )
    handleIntent(activity.intent)
  }

  override fun onNewIntent(intent: Intent) {
    handleIntent(intent)
  }

  /** A tap on a notification: tell Rust which request it was for. */
  private fun handleIntent(intent: Intent?) {
    val requestId = intent?.getStringExtra(PendingRequestNotifications.EXTRA_REQUEST_ID) ?: return
    // Consume it, so that a re-delivered intent does not activate twice.
    intent.removeExtra(PendingRequestNotifications.EXTRA_REQUEST_ID)
    val target = channel
    if (target != null) {
      target.send(JSObject().put("event", "activate").put("requestId", requestId))
    } else {
      undeliveredTap = requestId
    }
  }

  private fun sendForeground() {
    channel?.send(JSObject().put("event", "foreground").put("value", resumed))
  }

  @Command
  fun register(invoke: Invoke) {
    channel = invoke.parseArgs(RegisterArgs::class.java).onEvent
    invoke.resolve(JSObject().put("foreground", resumed))
    undeliveredTap?.let {
      undeliveredTap = null
      channel?.send(JSObject().put("event", "activate").put("requestId", it))
    }
  }

  @Command
  fun post(invoke: Invoke) {
    val args = invoke.parseArgs(PostArgs::class.java)
    when {
      // Rust only posts in the background; this guards the short window
      // between a resume and the event that tells Rust about it.
      resumed -> invoke.resolve(JSObject().put("posted", false))
      notificationsGranted() -> {
        notifications.post(args.notificationId, args.requestId, args.title, args.body, args.channelName)
        invoke.resolve(JSObject().put("posted", true))
      }
      // Ask once, at the first pending request; the request flow does not wait
      // for the answer on the Rust side beyond this call.
      !prefs.getBoolean("permission_asked", false) -> {
        prefs.edit().putBoolean("permission_asked", true).apply()
        waitingPost = args
        waitingGeneration = generation
        requestPermissionForAlias("notification", invoke, "afterNotificationPermission")
      }
      else -> invoke.resolve(JSObject().put("posted", false).put("denied", true))
    }
  }

  @PermissionCallback
  fun afterNotificationPermission(invoke: Invoke) {
    val args = waitingPost
    waitingPost = null
    if (!notificationsGranted()) {
      invoke.resolve(JSObject().put("posted", false).put("denied", true))
    } else if (args != null && !resumed && generation == waitingGeneration) {
      notifications.post(args.notificationId, args.requestId, args.title, args.body, args.channelName)
      invoke.resolve(JSObject().put("posted", true))
    } else {
      invoke.resolve(JSObject().put("posted", false))
    }
  }

  @Command
  fun cancel(invoke: Invoke) {
    notifications.cancel(invoke.parseArgs(CancelArgs::class.java).notificationId)
    invoke.resolve()
  }

  @Command
  fun cancelAll(invoke: Invoke) {
    notifications.cancelAll()
    invoke.resolve()
  }
}
