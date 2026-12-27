package dev.aetherdroid.homenext.state

import dev.aetherdroid.homenext.model.AppEntry
import dev.aetherdroid.homenext.model.GridPreset
import dev.aetherdroid.homenext.model.WorkspaceItem

/**
 * Pure-Kotlin state & layout engine powering AetherHome Next:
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
    // Seed folder sequence strictly past any restored folder IDs so IDs never collide after reload.
    private var nextFolderSeq: Int = (initialItems
        .filterIsInstance<WorkspaceItem.FolderTile>()
        .mapNotNull { it.id.removePrefix("folder_").toIntOrNull() }
        .maxOrNull() ?: 0) + 1

    val items: List<WorkspaceItem> get() = _items.toList()
    val dockPackages: List<String> get() = _dock.toList()

    /** Reorder an item via drag-and-drop from [fromIndex] to [toIndex] safely clamped. */
    fun moveItem(fromIndex: Int, toIndex: Int): Boolean {
        if (fromIndex !in _items.indices || toIndex !in _items.indices || fromIndex == toIndex) {
            return false
        }
        val moved = _items.removeAt(fromIndex)
        _items.add(toIndex, moved)
        return true
    }

    /** Create a custom user folder from two or more apps, removing standalone duplicates from root. */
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

    /** Remove an app from a folder back to workspace root; auto-dissolves empty folders. */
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

    /** Compute 2D DPAD / arrow-key focus movement across a paged tablet grid. */
    fun moveGridFocus(currentIndex: Int, deltaCol: Int, deltaRow: Int, preset: GridPreset): Int {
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
        /** Ranked fuzzy search: exact prefix (0) > word-start (1) > label substring (2) > package match (3). */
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
    }
}
