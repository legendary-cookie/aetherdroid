package dev.aetherdroid.homenext.model

/**
 * Core immutable data models for AetherHome Next.
 * Pure Kotlin (zero Android framework dependencies) so every workspace rule is unit-testable on JVM.
 */

enum class IconShapeStyle(val id: String, val label: String, val cornerFraction: Float) {
    Squircle("squircle", "Squircle", 0.28f),
    RoundedSquare("rounded", "Rounded", 0.22f),
    Circle("circle", "Circle", 0.50f),
    SoftTile("soft_tile", "Soft Tile", 0.16f),
}

enum class GridPreset(val id: String, val label: String, val cols: Int, val rows: Int) {
    Compact5x4("5x4", "5 × 4", 5, 4),
    Tablet6x4("6x4", "6 × 4", 6, 4),
    Dense7x4("7x4", "7 × 4", 7, 4),
    Wide8x5("8x5", "8 × 5", 8, 5),
}

data class AppEntry(
    val packageName: String,
    val rawLabel: String,
    val componentName: String = "",
    val isGame: Boolean = false,
    val isSystem: Boolean = false,
    val isUtility: Boolean = false,
) {
    /**
     * Fixes v0.6.0 visual QA defect where an app icon rendered with an empty text label.
     * Guarantees every visible launcher tile has a clean human-readable display name.
     */
    val displayLabel: String
        get() {
            val trimmed = rawLabel.trim()
            if (trimmed.isNotEmpty()) return trimmed
            val tail = packageName.substringAfterLast('.').ifBlank { "App" }
            return tail.replaceFirstChar { it.uppercaseChar() }
        }
}

sealed class WorkspaceItem {
    abstract val id: String

    data class AppTile(
        override val id: String,
        val packageName: String,
    ) : WorkspaceItem()

    data class FolderTile(
        override val id: String,
        val title: String,
        val packages: List<String>,
    ) : WorkspaceItem()

    data class WidgetTile(
        override val id: String,
        val appWidgetId: Int,
        val label: String,
        val spanCols: Int = 2,
        val spanRows: Int = 1,
    ) : WorkspaceItem()
}

data class AdaptiveIconPolicy(
    val shape: IconShapeStyle = IconShapeStyle.Squircle,
    /** Replaces harsh #FFFFFF circular plates in dark mode with soft dark charcoal backdrops. */
    val darkBackdropNormalization: Boolean = true,
    val activeIconPackPackage: String? = null,
)
