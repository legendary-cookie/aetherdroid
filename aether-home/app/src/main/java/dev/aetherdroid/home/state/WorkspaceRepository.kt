package dev.aetherdroid.home.state

import dev.aetherdroid.home.model.AppEntry
import dev.aetherdroid.home.model.TabletGridPreset
import dev.aetherdroid.home.model.WorkspaceItem

/**
 * Pure-Kotlin state & layout engine powering Aether Home v0.9.0:
 * - Drag-and-drop cell reordering (move / swap across grid slots)
 * - User-created custom folders (create, rename, add/remove apps, auto-dissolve when empty)
 * - Customizable tablet dock (up to 6 pinned slots)
 * - Ranked fuzzy app search (exact prefix > word boundary > substring > package name)
 * - Keyboard / DPAD 2D grid focus navigation
 */
class WorkspaceRepository(
    initialItems: List<WorkspaceItem> = emptyList(),
    initialDock: List<String> = emptyList(),
    val maxDockItems: Int = 6,
) {
    private val _items = initialItems.toMutableList()
    private val _dock = initialDock.distinct().take(maxDockItems).toMutableList()
    private var nextFolderSeq: Int = (initialItems
        .filterIsInstance<WorkspaceItem.FolderTile>()
        .mapNotNull { it.id.removePrefix("folder_").toIntOrNull() }
        .maxOrNull() ?: 0) + 1

    val items: List<WorkspaceItem> get() = _items.toList()
    val dockPackages: List<String> get() = _dock.toList()

    fun moveItem(fromIndex: Int, toIndex: Int): Boolean {
        if (fromIndex !in _items.indices || toIndex !in _items.indices || fromIndex == toIndex) {
            return false
        }
        val moved = _items.removeAt(fromIndex)
        _items.add(toIndex, moved)
        return true
    }

    fun createFolder(title: String, packages: List<String>): WorkspaceItem.FolderTile {
        val cleanTitle = title.trim().ifEmpty { "Folder" }
        val uniquePkgs = packages.map { it.trim() }.filter { it.isNotEmpty() }.distinct()
        val folder = WorkspaceItem.FolderTile(
            id = "folder_${nextFolderSeq++}",
            title = cleanTitle,
            packages = uniquePkgs,
        )
        _items.removeAll { it is WorkspaceItem.AppTile && it.packageName in uniquePkgs }
        _items.add(0, folder)
        return folder
    }

    fun renameFolder(folderId: String, newTitle: String): Boolean {
        val idx = _items.indexOfFirst { it is WorkspaceItem.FolderTile && it.id == folderId }
        if (idx == -1) return false
        val clean = newTitle.trim()
        if (clean.isEmpty()) return false
        val f = _items[idx] as WorkspaceItem.FolderTile
        _items[idx] = f.copy(title = clean)
        return true
    }

    fun addAppToFolder(folderId: String, packageName: String): Boolean {
        val idx = _items.indexOfFirst { it is WorkspaceItem.FolderTile && it.id == folderId }
        if (idx == -1) return false
        val f = _items[idx] as WorkspaceItem.FolderTile
        if (packageName in f.packages) return false
        _items[idx] = f.copy(packages = f.packages + packageName)
        _items.removeAll { it is WorkspaceItem.AppTile && it.packageName == packageName }
        return true
    }

    fun removeAppFromFolder(folderId: String, packageName: String): Boolean {
        val idx = _items.indexOfFirst { it is WorkspaceItem.FolderTile && it.id == folderId }
        if (idx == -1) return false
        val f = _items[idx] as WorkspaceItem.FolderTile
        if (packageName !in f.packages) return false
        val remaining = f.packages.filterNot { it == packageName }
        if (remaining.isEmpty()) {
            _items.removeAt(idx)
        } else {
            _items[idx] = f.copy(packages = remaining)
        }
        _items.add(WorkspaceItem.AppTile(id = "app_$packageName", packageName = packageName))
        return true
    }

    fun addWidget(appWidgetId: Int, label: String, spanCols: Int = 2, spanRows: Int = 1): WorkspaceItem.WidgetTile {
        val tile = WorkspaceItem.WidgetTile(
            id = "widget_$appWidgetId",
            appWidgetId = appWidgetId,
            label = label.ifBlank { "Widget" },
            spanCols = spanCols.coerceIn(1, 4),
            spanRows = spanRows.coerceIn(1, 3),
        )
        _items.add(tile)
        return tile
    }

    fun toggleDockPin(packageName: String): Boolean {
        return if (packageName in _dock) {
            _dock.remove(packageName)
            false
        } else {
            if (_dock.size >= maxDockItems) {
                _dock.removeAt(_dock.lastIndex)
            }
            _dock.add(packageName)
            true
        }
    }

    fun moveGridFocus(currentIndex: Int, deltaCol: Int, deltaRow: Int, preset: TabletGridPreset): Int {
        if (_items.isEmpty()) return -1
        val cols = preset.cols.coerceAtLeast(1)
        val clamped = currentIndex.coerceIn(0, _items.lastIndex)
        val row = clamped / cols
        val col = clamped % cols
        val nextCol = (col + deltaCol).coerceIn(0, cols - 1)
        val nextRow = (row + deltaRow).coerceAtLeast(0)
        return (nextRow * cols + nextCol).coerceIn(0, _items.lastIndex)
    }

    companion object {
        fun searchApps(apps: List<AppEntry>, query: String): List<AppEntry> {
            val q = query.trim().lowercase()
            if (q.isEmpty()) return apps
            return apps.mapNotNull { app ->
                val label = app.displayLabel.lowercase()
                val pkg = app.packageName.lowercase()
                val rank = when {
                    label.startsWith(q) -> 0
                    label.split(' ', '-', '_').any { it.startsWith(q) } -> 1
                    label.contains(q) -> 2
                    pkg.contains(q) -> 3
                    else -> return@mapNotNull null
                }
                rank to app
            }.sortedWith(compareBy<Pair<Int, AppEntry>> { it.first }.thenBy { it.second.displayLabel.lowercase() })
                .map { it.second }
        }

        /**
         * Compute how many icon rows fit cleanly inside [availableHeightDp] without clipping.
         */
        fun computeFittingRows(
            availableHeightDp: Float,
            iconSizeDp: Float,
            maxRows: Int,
            labelAndPadDp: Float = 28f,
            rowSpacingDp: Float = 10f,
        ): Int {
            val cellHeight = (iconSizeDp + labelAndPadDp).coerceAtLeast(48f)
            val rows = ((availableHeightDp + rowSpacingDp) / (cellHeight + rowSpacingDp)).toInt()
            return rows.coerceIn(2, maxRows.coerceAtLeast(2))
        }

        /**
         * Deduplicate default dock apps by category bucket and normalized label so duplicate
         * Files/Folder icons never appear together in the dock.
         */
        fun computeDefaultDockPackages(
            candidates: List<Pair<String, String>>,
            legacyHiddenPackages: Set<String> = emptySet(),
            maxItems: Int = 4,
        ): List<String> {
            val buckets: List<List<String>> = listOf(
                listOf("com.android.vending"),
                listOf("chrome", "browser"),
                listOf("documentsui", "files"),
                listOf("settings"),
            )
            val selected = mutableListOf<String>()
            val seenLabels = mutableSetOf<String>()
            for (keywords in buckets) {
                val match = candidates.firstOrNull { (pkg, label) ->
                    pkg !in legacyHiddenPackages &&
                        pkg !in selected &&
                        label.trim().lowercase() !in seenLabels &&
                        keywords.any { kw -> pkg == kw || pkg.contains(kw, ignoreCase = true) }
                }
                if (match != null) {
                    selected.add(match.first)
                    seenLabels.add(match.second.trim().lowercase())
                }
                if (selected.size >= maxItems) break
            }
            return selected
        }
    }
}
