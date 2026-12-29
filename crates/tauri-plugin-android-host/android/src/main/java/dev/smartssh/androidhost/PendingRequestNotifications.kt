package dev.smartssh.androidhost

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import androidx.core.app.NotificationCompat

/**
 * Notifications for requests that wait for the user while the app is in the
 * background (Spec 0119). They live on their own high-importance channel,
 * separate from the `sessions` channel of [SessionService], and carry a tag so
 * that cancelling "all" never touches the foreground-service notification.
 * The text comes from Rust (localized, kind/server/source only); nothing of it
 * is logged.
 */
class PendingRequestNotifications(private val context: Context) {
  companion object {
    const val CHANNEL_ID = "pending_requests"
    const val EXTRA_REQUEST_ID = "dev.smartssh.androidhost.extra.REQUEST_ID"
    private const val TAG = "pending_request"
  }

  private val manager: NotificationManager
    get() = context.getSystemService(NotificationManager::class.java)

  fun post(notificationId: Int, requestId: String, title: String, body: String, channelName: String) {
    // Creating an existing channel updates its name only; the user's own
    // settings for the channel stay.
    manager.createNotificationChannel(
      NotificationChannel(CHANNEL_ID, channelName, NotificationManager.IMPORTANCE_HIGH)
    )
    val launch =
      context.packageManager.getLaunchIntentForPackage(context.packageName) ?: return
    launch.putExtra(EXTRA_REQUEST_ID, requestId)
    // One PendingIntent per notification (request code = notification id) so
    // that each tap carries the id of its own request.
    val open =
      PendingIntent.getActivity(
        context,
        notificationId,
        launch,
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
      )
    val notification =
      NotificationCompat.Builder(context, CHANNEL_ID)
        .setSmallIcon(context.applicationInfo.icon)
        .setContentTitle(title)
        .setContentText(body)
        .setStyle(NotificationCompat.BigTextStyle().bigText(body))
        .setContentIntent(open)
        .setAutoCancel(true)
        .setCategory(NotificationCompat.CATEGORY_MESSAGE)
        .setPriority(NotificationCompat.PRIORITY_HIGH)
        .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
        // Shown on the lock screen only when the user hides sensitive content
        // (stock setting: the full notification is shown): the channel name
        // only, no kind, server or source.
        .setPublicVersion(
          NotificationCompat.Builder(context, CHANNEL_ID)
            .setSmallIcon(context.applicationInfo.icon)
            .setContentTitle(channelName)
            .build()
        )
        .build()
    manager.notify(TAG, notificationId, notification)
  }

  fun cancel(notificationId: Int) {
    manager.cancel(TAG, notificationId)
  }

  /** Cancels every pending-request notification, and nothing else. */
  fun cancelAll() {
    for (active in manager.activeNotifications) {
      if (active.tag == TAG) manager.cancel(TAG, active.id)
    }
  }
}
