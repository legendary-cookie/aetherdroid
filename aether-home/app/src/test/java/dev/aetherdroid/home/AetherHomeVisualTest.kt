package dev.aetherdroid.home

import android.graphics.Bitmap
import android.graphics.Canvas
import androidx.activity.ComponentActivity
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.io.File

@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class AetherHomeVisualTest {

    @get:Rule
    val composeRule = createAndroidComposeRule<ComponentActivity>()

    private fun sampleTabletApps(): List<LaunchableApp> = listOf(
        LaunchableApp("com.android.vending", "Play Store", isGame = false, isSystem = true, isUtility = false, icon = null),
        LaunchableApp("org.mozilla.firefox", "Browser", isGame = false, isSystem = false, isUtility = false, icon = null),
        LaunchableApp("com.example.game.arpg", "Aether Chronicles", isGame = true, isSystem = false, isUtility = false, icon = null),
        LaunchableApp("io.anuke.mindustry", "Mindustry", isGame = true, isSystem = false, isUtility = false, icon = null),
        LaunchableApp("com.example.game.tactics", "Starfront Tactics", isGame = true, isSystem = false, isUtility = false, icon = null),
        LaunchableApp("com.example.notes", "Notes", isGame = false, isSystem = false, isUtility = false, icon = null),
        LaunchableApp("com.android.documentsui", "Files", isGame = false, isSystem = true, isUtility = true, icon = null),
        LaunchableApp("com.android.settings", "Settings", isGame = false, isSystem = true, isUtility = true, icon = null),
        LaunchableApp("com.android.deskclock", "Clock", isGame = false, isSystem = true, isUtility = true, icon = null),
        LaunchableApp("com.android.calculator2", "Calculator", isGame = false, isSystem = true, isUtility = true, icon = null),
        LaunchableApp("com.android.gallery3d", "Gallery", isGame = false, isSystem = true, isUtility = true, icon = null),
    )

    private fun saveIfRequested(fileName: String) {
        val dir = System.getenv("AETHER_SCREENSHOT_DIR") ?: System.getProperty("aether.screenshot.dir") ?: return
        val outDir = File(dir).apply { mkdirs() }
        val rootView = composeRule.activity.window.decorView.rootView
        val w = rootView.width.coerceAtLeast(1)
        val h = rootView.height.coerceAtLeast(1)
        val bmp = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
        rootView.draw(Canvas(bmp))
        File(outDir, fileName).outputStream().use { out ->
            bmp.compress(Bitmap.CompressFormat.PNG, 100, out)
        }
    }

    @Test
    @Config(sdk = [34], qualifiers = "w1280dp-h720dp-land-mdpi")
    fun captureTabletHorizonLandscape() {
        composeRule.setContent {
            MaterialTheme(colorScheme = darkColorScheme(primary = Color(0xFF2E9BFF))) {
                AetherTabletHome(
                    drawerTrigger = mutableStateOf(false),
                    folderTrigger = mutableStateOf(false),
                    customizeTrigger = mutableStateOf(false),
                    initialAppsOverride = sampleTabletApps(),
                    initialWallpaperOverride = WallpaperStyle.AetherHorizon,
                )
            }
        }
        composeRule.waitForIdle()
        composeRule.onNodeWithText("Aether Chronicles").assertExists()
        saveIfRequested("v10_aether_home_horizon_landscape.png")
    }

    @Test
    @Config(sdk = [34], qualifiers = "w1280dp-h720dp-land-mdpi")
    fun captureTabletGlacierLight() {
        composeRule.setContent {
            MaterialTheme(colorScheme = darkColorScheme(primary = Color(0xFF2E9BFF))) {
                AetherTabletHome(
                    drawerTrigger = mutableStateOf(false),
                    folderTrigger = mutableStateOf(false),
                    customizeTrigger = mutableStateOf(false),
                    initialAppsOverride = sampleTabletApps(),
                    initialWallpaperOverride = WallpaperStyle.AetherGlacier,
                )
            }
        }
        composeRule.waitForIdle()
        composeRule.onNodeWithText("Mindustry").assertExists()
        saveIfRequested("v10_aether_home_glacier_light.png")
    }

    @Test
    @Config(sdk = [34], qualifiers = "w1280dp-h720dp-land-mdpi")
    fun captureHomeCustomizeModal() {
        composeRule.setContent {
            MaterialTheme(colorScheme = darkColorScheme(primary = Color(0xFF2E9BFF))) {
                AetherTabletHome(
                    drawerTrigger = mutableStateOf(false),
                    folderTrigger = mutableStateOf(false),
                    customizeTrigger = mutableStateOf(true),
                    initialAppsOverride = sampleTabletApps(),
                    initialWallpaperOverride = WallpaperStyle.AetherHorizon,
                )
            }
        }
        composeRule.waitForIdle()
        composeRule.onNodeWithText("Home settings").assertExists()
        saveIfRequested("v10_aether_home_customize_modal.png")
    }

    @Test
    @Config(sdk = [34], qualifiers = "w412dp-h915dp-port-xhdpi")
    fun capturePortraitDusk() {
        composeRule.setContent {
            MaterialTheme(colorScheme = darkColorScheme(primary = Color(0xFF2E9BFF))) {
                AetherTabletHome(
                    drawerTrigger = mutableStateOf(false),
                    folderTrigger = mutableStateOf(false),
                    customizeTrigger = mutableStateOf(false),
                    initialAppsOverride = sampleTabletApps(),
                    initialWallpaperOverride = WallpaperStyle.AetherDusk,
                )
            }
        }
        composeRule.waitForIdle()
        composeRule.onNodeWithText("Aether Chronicles").assertExists()
        saveIfRequested("v10_aether_home_portrait_dusk.png")
    }
}
