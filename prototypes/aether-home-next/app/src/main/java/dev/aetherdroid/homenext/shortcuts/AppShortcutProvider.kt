package dev.aetherdroid.homenext.shortcuts

import android.content.Context
import android.content.pm.LauncherApps
import android.content.pm.ShortcutInfo
import android.os.Process

/**
 * Official public Android `LauncherApps` API wrapper providing deep app shortcuts
 * on long-press menus without hidden APIs or privileged permissions.
 */
object AppShortcutProvider {
    data class DeepShortcut(
        val id: String,
        val packageName: String,
        val shortLabel: String,
        val info: ShortcutInfo,
    )

    fun queryShortcuts(context: Context, packageName: String, limit: Int = 4): List<DeepShortcut> {
        val launcherApps = context.getSystemService(Context.LAUNCHER_APPS_SERVICE) as? LauncherApps
            ?: return emptyList()
        if (!launcherApps.hasShortcutHostPermission()) {
            return emptyList()
        }
        return runCatching {
            val query = LauncherApps.ShortcutQuery()
                .setPackage(packageName)
                .setQueryFlags(
                    LauncherApps.ShortcutQuery.FLAG_MATCH_DYNAMIC or
                        LauncherApps.ShortcutQuery.FLAG_MATCH_MANIFEST or
                        LauncherApps.ShortcutQuery.FLAG_MATCH_PINNED
                )
            val list = launcherApps.getShortcuts(query, Process.myUserHandle()).orEmpty()
            list.take(limit).map { info ->
                DeepShortcut(
                    id = info.id,
                    packageName = info.`package`,
                    shortLabel = (info.shortLabel ?: info.longLabel ?: info.id).toString(),
                    info = info,
                )
            }
        }.getOrDefault(emptyList())
    }

    fun launchShortcut(context: Context, shortcut: DeepShortcut): Boolean {
        val launcherApps = context.getSystemService(Context.LAUNCHER_APPS_SERVICE) as? LauncherApps
            ?: return false
        return runCatching {
            launcherApps.startShortcut(shortcut.info, null, null)
            true
        }.getOrDefault(false)
    }
}
