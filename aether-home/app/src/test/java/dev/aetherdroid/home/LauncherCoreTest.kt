package dev.aetherdroid.home

import dev.aetherdroid.home.icons.IconPackParser
import dev.aetherdroid.home.model.AppEntry
import dev.aetherdroid.home.model.TabletGridPreset
import dev.aetherdroid.home.model.WorkspaceItem
import dev.aetherdroid.home.state.WorkspaceRepository
import org.junit.Assert.*
import org.junit.Test

class LauncherCoreTest {
    @Test
    fun missingRawLabelFallsBackToCapitalizedPackageSegment() {
        val blank = AppEntry(packageName = "org.chromium.webview_shell", rawLabel = "   ")
        assertEquals("Webview_shell", blank.displayLabel)

        val normal = AppEntry(packageName = "com.android.vending", rawLabel = "Play Store")
        assertEquals("Play Store", normal.displayLabel)
    }

    @Test
    fun dragAndDropReorderAndCustomFolderLifecycleWork() {
        val repo = WorkspaceRepository(
            initialItems = listOf(
                WorkspaceItem.AppTile("a1", "com.game.alpha"),
                WorkspaceItem.AppTile("a2", "com.game.beta"),
                WorkspaceItem.AppTile("a3", "com.util.files"),
            ),
            initialDock = listOf("com.android.vending"),
        )

        assertTrue(repo.moveItem(2, 0))
        assertEquals("a3", repo.items[0].id)

        val folder = repo.createFolder("Games", listOf("com.game.alpha", "com.game.beta"))
        assertTrue(repo.renameFolder(folder.id, "Favorite Games"))
        val updated = repo.items.filterIsInstance<WorkspaceItem.FolderTile>().first()
        assertEquals("Favorite Games", updated.title)
        assertEquals(2, updated.packages.size)

        assertTrue(repo.removeAppFromFolder(folder.id, "com.game.alpha"))
        assertTrue(repo.removeAppFromFolder(folder.id, "com.game.beta"))
        assertTrue(repo.items.filterIsInstance<WorkspaceItem.FolderTile>().isEmpty())
        assertTrue(repo.items.filterIsInstance<WorkspaceItem.AppTile>().any { it.packageName == "com.game.alpha" })
    }

    @Test
    fun rankedFuzzySearchPrioritizesExactPrefixOverSubstring() {
        val apps = listOf(
            AppEntry("com.other.myplay", "My Play Tools"),
            AppEntry("com.android.vending", "Play Store"),
            AppEntry("com.demo.display", "Display Calibration"),
        )
        val ranked = WorkspaceRepository.searchApps(apps, "play")
        assertEquals("com.android.vending", ranked[0].packageName)
        assertEquals("com.other.myplay", ranked[1].packageName)
        assertEquals("com.demo.display", ranked[2].packageName)
    }

    @Test
    fun parsesStandardNovaAppFilterIconPackXml() {
        val xml = """
            <resources>
                <item component="ComponentInfo{com.android.vending/com.android.vending.AssetBrowserActivity}" drawable="ic_play_store" />
                <item drawable="ic_settings_dark" component="ComponentInfo{com.android.settings/com.android.settings.Settings}" />
            </resources>
        """.trimIndent()
        val pack = IconPackParser.parseAppFilterXml(xml)
        assertEquals(
            "ic_play_store",
            pack.resolve("com.android.vending", "com.android.vending.AssetBrowserActivity")
        )
        assertEquals("ic_settings_dark", pack.resolve("com.android.settings"))
    }

    @Test
    fun keyboardGridFocusMovesAcrossRowsAndColumnsSafely() {
        val repo = WorkspaceRepository(
            initialItems = (0 until 12).map { WorkspaceItem.AppTile("t$it", "pkg.$it") }
        )
        assertEquals(1, repo.moveGridFocus(0, 1, 0, TabletGridPreset.Tablet6x4))
        assertEquals(6, repo.moveGridFocus(0, 0, 1, TabletGridPreset.Tablet6x4))
        assertEquals(11, repo.moveGridFocus(11, 5, 5, TabletGridPreset.Tablet6x4))
    }

    @Test
    fun restoredFoldersNeverCollideOnNewFolderIds() {
        val repo = WorkspaceRepository(
            initialItems = listOf(
                WorkspaceItem.FolderTile("folder_4", "Existing", listOf("com.a")),
                WorkspaceItem.AppTile("a1", "com.b"),
            )
        )
        val created = repo.createFolder("Second", listOf("com.b"))
        assertEquals("folder_5", created.id)
        assertEquals(2, repo.items.filterIsInstance<WorkspaceItem.FolderTile>().map { it.id }.distinct().size)
    }

    @Test
    fun computeFittingRowsPreventsClippedThirdRowOn720pLandscape() {
        assertEquals(2, WorkspaceRepository.computeFittingRows(220f, 50f, maxRows = 4))
        assertEquals(4, WorkspaceRepository.computeFittingRows(360f, 50f, maxRows = 4))
    }

    @Test
    fun computeDefaultDockPackagesDeduplicatesFilesAndBrowserBuckets() {
        val candidates = listOf(
            "com.android.vending" to "Play Store",
            "com.android.chrome" to "Chrome",
            "org.mozilla.browser" to "Browser",
            "com.android.documentsui" to "Files",
            "com.google.android.apps.nbu.files" to "Files",
            "com.android.settings" to "Settings",
        )
        val dock = WorkspaceRepository.computeDefaultDockPackages(candidates)
        assertEquals(
            listOf(
                "com.android.vending",
                "com.android.chrome",
                "com.android.documentsui",
                "com.android.settings",
            ),
            dock,
        )
    }
}
