package dev.aetherdroid.homenext.widgets

import android.appwidget.AppWidgetHost
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProviderInfo
import android.content.Context

/**
 * Public-API Android `AppWidgetHost` lifecycle controller for AetherHome Next tablet widgets.
 */
class WidgetHostController(context: Context, hostId: Int = DEFAULT_HOST_ID) {
    private val appContext = context.applicationContext
    val manager: AppWidgetManager = AppWidgetManager.getInstance(appContext)
    val host: AppWidgetHost = AppWidgetHost(appContext, hostId)

    fun startListening() {
        runCatching { host.startListening() }
    }

    fun stopListening() {
        runCatching { host.stopListening() }
    }

    fun allocateWidgetId(): Int = host.allocateAppWidgetId()

    fun releaseWidgetId(widgetId: Int) {
        runCatching { host.deleteAppWidgetId(widgetId) }
    }

    fun installedProviders(): List<AppWidgetProviderInfo> =
        runCatching { manager.installedProviders.orEmpty() }.getOrDefault(emptyList())

    companion object {
        const val DEFAULT_HOST_ID = 0xAE74
    }
}
