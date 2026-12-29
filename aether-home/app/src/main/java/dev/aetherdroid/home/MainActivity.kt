package dev.aetherdroid.home

import android.content.Context
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.Canvas as AndroidCanvas
import android.graphics.drawable.BitmapDrawable
import android.graphics.drawable.Drawable
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.Shadow
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

private val BgDark = Color(0xFF12151B)
private val SurfaceDark = Color(0xFF191D25)
private val SurfaceGlass = Color(0xBA141820)
private val SurfaceGlassLight = Color(0xD9F4F7FC)
private val BorderSubtle = Color(0x1EFFFFFF)
private val BorderSubtleLight = Color(0x1F141923)
private val BorderDark = Color(0xFF28303E)
private val AccentBlue = Color(0xFF2E9BFF)
private val TextPrimary = Color(0xFFF2F5F9)
private val TextPrimaryLight = Color(0xFF141923)
private val TextMuted = Color(0xFF8792A4)
private val TextMutedLight = Color(0xFF5D697E)

// Legacy AOSP telephony/search clutter hidden by default on tablet Gaming/Lite desktops (always unhideable!)
private val LEGACY_HIDDEN_PACKAGES = setOf(
    "com.android.quicksearchbox",
    "com.android.dialer",
    "com.google.android.dialer",
    "com.android.phone",
    "com.android.messaging",
    "com.android.mms",
    "com.google.android.apps.messaging",
    "com.android.contacts",
    "com.google.android.contacts",
    "com.android.stk",
    "com.android.simappdialog",
    "org.chromium.webview_shell",
    "com.android.providers.downloads.ui",
)

private val SYSTEM_UTILITY_KEYWORDS = listOf(
    "settings", "documentsui", "files", "gallery", "photos",
    "contacts", "dialer", "messaging", "mms", "deskclock",
    "clock", "calendar", "calculator", "camera", "soundrecorder",
    "music", "quicksearchbox", "webview", "simtoolkit", "stk"
)

enum class WallpaperStyle(
    val id: String,
    val label: String,
    val drawableRes: Int?,
    val isLight: Boolean,
    val swatchA: Color,
    val swatchB: Color,
) {
    AetherHorizon("horizon", "Aether Horizon", R.drawable.wallpaper_aether_horizon, false, Color(0xFF10141C), Color(0xFF2E6CA8)),
    AetherGlacier("glacier", "Aether Glacier", R.drawable.wallpaper_aether_glacier, true, Color(0xFFEEF2F7), Color(0xFF9ACCF4)),
    AetherObsidian("obsidian", "Obsidian", R.drawable.wallpaper_aether_obsidian, false, Color(0xFF0E1117), Color(0xFF2B3240)),
    AetherDusk("dusk", "Twilight Dusk", R.drawable.wallpaper_aether_dusk, false, Color(0xFF141B2D), Color(0xFF58657E)),
}

enum class IconShape(val id: String, val label: String, val cornerPercent: Int) {
    Squircle("squircle", "Squircle", 28),
    Circle("circle", "Circle", 50),
    Rounded("rounded", "Rounded", 20),
}

enum class GridPreset(val id: String, val label: String, val cols: Int, val rows: Int) {
    Compact5x4("5x4", "5 × 4", 5, 4),
    Standard6x4("6x4", "6 × 4", 6, 4),
    Dense7x4("7x4", "7 × 4", 7, 4),
}

enum class IconScale(val id: String, val label: String, val sizeDp: Dp) {
    Small("small", "Compact", 44.dp),
    Medium("medium", "Default", 50.dp),
    Large("large", "Large", 56.dp),
}

data class LaunchableApp(
    val packageName: String,
    val label: String,
    val isGame: Boolean,
    val isSystem: Boolean,
    val isUtility: Boolean,
    val icon: ImageBitmap?,
)

class MainActivity : ComponentActivity() {
    private val drawerTrigger = mutableStateOf(false)
    private val folderTrigger = mutableStateOf(false)
    private val customizeTrigger = mutableStateOf(false)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(android.graphics.Color.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.dark(android.graphics.Color.TRANSPARENT),
        )
        applyIntentTriggers(intent)
        setContent {
            MaterialTheme(
                colorScheme = darkColorScheme(
                    background = BgDark,
                    surface = SurfaceDark,
                    primary = AccentBlue,
                    onPrimary = Color(0xFF0A1016),
                    onBackground = TextPrimary,
                    onSurface = TextPrimary,
                )
            ) {
                AetherTabletHome(
                    drawerTrigger = drawerTrigger,
                    folderTrigger = folderTrigger,
                    customizeTrigger = customizeTrigger,
                )
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        applyIntentTriggers(intent)
    }

    private fun applyIntentTriggers(intent: Intent) {
        if (intent.getBooleanExtra("open_drawer", false)) drawerTrigger.value = true
        if (intent.getBooleanExtra("open_folder", false)) folderTrigger.value = true
        if (intent.getBooleanExtra("open_customize", false)) customizeTrigger.value = true
    }
}

private fun drawableToBitmap(drawable: Drawable, sizePx: Int = 128): ImageBitmap? = runCatching {
    if (drawable is BitmapDrawable && drawable.bitmap != null) {
        return drawable.bitmap.asImageBitmap()
    }
    val bmp = Bitmap.createBitmap(sizePx, sizePx, Bitmap.Config.ARGB_8888)
    val canvas = AndroidCanvas(bmp)
    drawable.setBounds(0, 0, canvas.width, canvas.height)
    drawable.draw(canvas)
    bmp.asImageBitmap()
}.getOrNull()

private fun queryLaunchableApps(pm: PackageManager, selfPkg: String): List<LaunchableApp> {
    val intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
    val resolved = pm.queryIntentActivities(intent, 0)
    return resolved
        .filter { it.activityInfo.packageName != selfPkg }
        .distinctBy { it.activityInfo.packageName }
        .map { ri ->
            val pkg = ri.activityInfo.packageName
            val appInfo = ri.activityInfo.applicationInfo
            val isSystem = (appInfo.flags and ApplicationInfo.FLAG_SYSTEM) != 0
            val isGame = (Build.VERSION.SDK_INT >= 26 && appInfo.category == ApplicationInfo.CATEGORY_GAME) ||
                @Suppress("DEPRECATION") ((appInfo.flags and ApplicationInfo.FLAG_IS_GAME) != 0) ||
                pkg.contains("game", ignoreCase = true) ||
                pkg.contains("pixeldungeon", ignoreCase = true) ||
                pkg.contains("supercell", ignoreCase = true) ||
                pkg.contains("minetest", ignoreCase = true) ||
                pkg.contains("supertux", ignoreCase = true)
            val isUtility = isSystem && SYSTEM_UTILITY_KEYWORDS.any { k -> pkg.contains(k, ignoreCase = true) }
            LaunchableApp(
                packageName = pkg,
                label = ri.loadLabel(pm).toString(),
                isGame = isGame,
                isSystem = isSystem,
                isUtility = isUtility,
                icon = drawableToBitmap(ri.loadIcon(pm)),
            )
        }
        .sortedWith(
            compareByDescending<LaunchableApp> { it.isGame }
                .thenBy { it.isSystem }
                .thenBy { it.label.lowercase(Locale.getDefault()) }
        )
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
internal fun AetherTabletHome(
    drawerTrigger: MutableState<Boolean>,
    folderTrigger: MutableState<Boolean>,
    customizeTrigger: MutableState<Boolean>,
    initialAppsOverride: List<LaunchableApp>? = null,
    initialWallpaperOverride: WallpaperStyle? = null,
) {
    val ctx = LocalContext.current
    val pm = ctx.packageManager
    val prefs = remember { ctx.getSharedPreferences("aether_home_v6", Context.MODE_PRIVATE) }

    var apps by remember { mutableStateOf(initialAppsOverride ?: queryLaunchableApps(pm, ctx.packageName)) }
    var showHiddenLegacy by remember { mutableStateOf(prefs.getBoolean("show_hidden_legacy", false)) }
    var wallpaper by remember {
        val saved = prefs.getString("wallpaper", WallpaperStyle.AetherHorizon.id)
        mutableStateOf(
            initialWallpaperOverride
                ?: WallpaperStyle.entries.find { it.id == saved }
                ?: WallpaperStyle.AetherHorizon,
        )
    }
    var iconShape by remember {
        val saved = prefs.getString("icon_shape", IconShape.Squircle.id)
        mutableStateOf(IconShape.entries.find { it.id == saved } ?: IconShape.Squircle)
    }
    val isPortrait = androidx.compose.ui.platform.LocalConfiguration.current.let { it.screenHeightDp > it.screenWidthDp }
    val onWallText = if (wallpaper.isLight) TextPrimaryLight else TextPrimary
    val onWallMuted = if (wallpaper.isLight) TextMutedLight else Color(0xD9E4E9F2)
    val glassBg = if (wallpaper.isLight) SurfaceGlassLight else SurfaceGlass
    val glassBorder = if (wallpaper.isLight) BorderSubtleLight else BorderSubtle
    val tileShape = RoundedCornerShape(percent = iconShape.cornerPercent)
    var gridPreset by remember {
        val saved = prefs.getString("grid", GridPreset.Standard6x4.id)
        mutableStateOf(GridPreset.entries.find { it.id == saved } ?: GridPreset.Standard6x4)
    }
    var iconScale by remember {
        val saved = prefs.getString("icon_scale", IconScale.Medium.id)
        mutableStateOf(IconScale.entries.find { it.id == saved } ?: IconScale.Medium)
    }
    var customOrder by remember {
        val saved = prefs.getString("app_order", "") ?: ""
        mutableStateOf(saved.split(",").filter { it.isNotBlank() })
    }
    var dockPkgs by remember {
        val saved = prefs.getString("dock_pkgs", null)
        val initial = if (saved != null) {
            saved.split(",").filter { it.isNotBlank() }
        } else {
            dev.aetherdroid.home.state.WorkspaceRepository.computeDefaultDockPackages(
                candidates = apps.map { it.packageName to it.label },
                legacyHiddenPackages = LEGACY_HIDDEN_PACKAGES,
                maxItems = 4,
            )
        }
        mutableStateOf(initial)
    }
    var recentPkgs by remember { mutableStateOf(listOf<String>()) }
    var showDrawer by drawerTrigger
    var showSystemFolder by folderTrigger
    var showCustomize by customizeTrigger
    var drawerFilter by remember { mutableStateOf("All") }
    var searchQuery by remember { mutableStateOf("") }
    var contextMenuApp by remember { mutableStateOf<LaunchableApp?>(null) }

    var now by remember { mutableStateOf(Date()) }
    LaunchedEffect(Unit) {
        while (true) {
            now = Date()
            delay(15_000)
        }
    }

    val timeStr = remember(now) { SimpleDateFormat("HH:mm", Locale.getDefault()).format(now) }
    val dateStr = remember(now) { SimpleDateFormat("EEE, d MMMM", Locale.getDefault()).format(now) }

    // Partition apps cleanly:
    // - Legacy telephony/search clutter hidden by default (toggleable in Home settings)
    // - Play Store (com.android.vending) stays prominent on Gaming Edition (never buried in System folder)
    // - Clean system utilities sit inside the translucent "System" folder
    val visibleApps = remember(apps, showHiddenLegacy) {
        if (showHiddenLegacy) apps else apps.filterNot { it.packageName in LEGACY_HIDDEN_PACKAGES }
    }
    val hasPlayStore = remember(apps) { apps.any { it.packageName == "com.android.vending" } }
    val dockSet = remember(dockPkgs) { dockPkgs.toSet() }
    val systemFolderApps = remember(visibleApps, dockSet) {
        visibleApps
            .filter { it.isUtility && it.packageName != "com.android.vending" && it.packageName !in dockSet }
            .sortedBy { it.label.lowercase(Locale.getDefault()) }
    }
    val systemFolderSet = remember(systemFolderApps) { systemFolderApps.map { it.packageName }.toSet() }

    val homeApps = remember(visibleApps, dockSet, systemFolderSet, customOrder) {
        val raw = visibleApps.filter { it.packageName !in dockSet && it.packageName !in systemFolderSet }
        val orderMap = customOrder.withIndex().associate { (i, pkg) -> pkg to i }
        raw.sortedWith(
            compareByDescending<LaunchableApp> { it.packageName == "com.android.vending" }
                .thenBy { orderMap[it.packageName] ?: Int.MAX_VALUE }
                .thenByDescending { it.isGame }
                .thenBy { it.label.lowercase(Locale.getDefault()) }
        )
    }

    val dockApps = remember(apps, dockPkgs) {
        dockPkgs.mapNotNull { pkg -> apps.find { it.packageName == pkg } }.take(5)
    }

    fun persistOrder(list: List<String>) {
        customOrder = list
        prefs.edit().putString("app_order", list.joinToString(",")).apply()
    }

    fun toggleDockPin(pkg: String) {
        val next = if (pkg in dockPkgs) {
            dockPkgs.filterNot { it == pkg }
        } else {
            (dockPkgs + pkg).distinct().take(5)
        }
        dockPkgs = next
        prefs.edit().putString("dock_pkgs", next.joinToString(",")).apply()
    }

    fun moveHomeApp(pkg: String, delta: Int) {
        val current = homeApps.map { it.packageName }.toMutableList()
        val idx = current.indexOf(pkg)
        if (idx == -1) return
        val target = (idx + delta).coerceIn(0, current.lastIndex)
        if (target != idx) {
            val item = current.removeAt(idx)
            current.add(target, item)
            persistOrder(current)
        }
    }

    fun launchPkg(pkg: String) {
        pm.getLaunchIntentForPackage(pkg)?.let { launch ->
            launch.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            ctx.startActivity(launch)
            recentPkgs = (listOf(pkg) + recentPkgs.filterNot { it == pkg }).take(10)
            showDrawer = false
            showSystemFolder = false
        }
    }

    fun openAppInfo(pkg: String) {
        runCatching {
            val i = Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:$pkg"))
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            ctx.startActivity(i)
        }
    }

    fun requestUninstall(pkg: String) {
        runCatching {
            val i = Intent(Intent.ACTION_DELETE, Uri.parse("package:$pkg"))
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            ctx.startActivity(i)
        }
    }

    // Responsive Landscape & Portrait Grid Columns (6x4 landscape / 4x5 portrait)
    val effectiveCols = if (isPortrait) 4 else gridPreset.cols
    val maxGridRows = if (isPortrait) 5 else (gridPreset.rows - 1)

    Box(
        modifier = Modifier
            .fillMaxSize()
            .pointerInput(Unit) {
                detectVerticalDragGestures { _, dragAmount ->
                    if (dragAmount < -36f && !showDrawer && !showSystemFolder && !showCustomize) {
                        apps = queryLaunchableApps(pm, ctx.packageName)
                        drawerFilter = "All"
                        showDrawer = true
                    }
                }
            }
            .combinedClickable(
                interactionSource = remember { androidx.compose.foundation.interaction.MutableInteractionSource() },
                indication = null,
                onClick = {},
                onLongClick = { showCustomize = true },
            ),
    ) {
        // 1. Atmospheric Modern Tablet Wallpaper (Zero crude waves, zero kiosk gradients)
        AtmosphericTabletWallpaper(style = wallpaper, modifier = Modifier.fillMaxSize())

        // 2. Main Tablet Home Content (Top Glance Widget + Paged Real App Grid + Floating Dock)
        Column(
            modifier = Modifier
                .fillMaxSize()
                .statusBarsPadding()
                .navigationBarsPadding()
                .padding(horizontal = if (isPortrait) 16.dp else 24.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.SpaceBetween,
        ) {
            // Top Pixel-Tablet / One UI Glance Row (zero harsh outline borders!)
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.Top,
            ) {
                Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(
                        text = timeStr,
                        color = onWallText,
                        fontSize = if (isPortrait) 34.sp else 40.sp,
                        fontWeight = FontWeight.Light,
                        letterSpacing = (-1.2).sp,
                        style = TextStyle(
                            shadow = if (wallpaper.isLight) null else Shadow(
                                color = Color(0x55000000),
                                offset = Offset(0f, 2f),
                                blurRadius = 8f,
                            )
                        ),
                    )
                    Text(
                        text = dateStr,
                        color = onWallMuted,
                        fontSize = 13.5.sp,
                        fontWeight = FontWeight.Normal,
                        style = TextStyle(
                            shadow = if (wallpaper.isLight) null else Shadow(
                                color = Color(0x44000000),
                                offset = Offset(0f, 1f),
                                blurRadius = 4f,
                            )
                        ),
                    )
                }

                // Frosted borderless top-right quick pills (Search + Customize)
                Row(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Surface(
                        color = glassBg,
                        shape = RoundedCornerShape(999.dp),
                        border = BorderStroke(0.5.dp, glassBorder),
                        modifier = Modifier.clickable {
                            apps = queryLaunchableApps(pm, ctx.packageName)
                            drawerFilter = "All"
                            showDrawer = true
                        },
                    ) {
                        Row(
                            modifier = Modifier.padding(horizontal = 14.dp, vertical = 8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(7.dp),
                        ) {
                            Icon(Icons.Rounded.Search, contentDescription = "Search apps", tint = onWallMuted, modifier = Modifier.size(16.dp))
                            Text("Search apps", color = onWallMuted, fontSize = 12.5.sp)
                        }
                    }

                    Surface(
                        color = glassBg,
                        shape = CircleShape,
                        border = BorderStroke(0.5.dp, glassBorder),
                        modifier = Modifier.clickable { showCustomize = true },
                    ) {
                        Box(modifier = Modifier.padding(8.dp)) {
                            Icon(Icons.Rounded.Tune, contentDescription = "Home settings", tint = onWallText, modifier = Modifier.size(18.dp))
                        }
                    }
                }
            }

            // Middle Multi-Page Real Tablet Icon Grid (BoxWithConstraints prevents clipped rows)
            BoxWithConstraints(
                modifier = Modifier
                    .weight(1f)
                    .fillMaxWidth()
                    .padding(top = 10.dp, bottom = 6.dp),
            ) {
                val fittingRows = dev.aetherdroid.home.state.WorkspaceRepository.computeFittingRows(
                    availableHeightDp = maxHeight.value,
                    iconSizeDp = iconScale.sizeDp.value,
                    maxRows = maxGridRows,
                )
                val itemsPerPage = (effectiveCols * fittingRows).coerceAtLeast(effectiveCols * 2)
                val totalSlots = homeApps.size + if (systemFolderApps.isNotEmpty()) 1 else 0
                val pageCount = ((totalSlots + itemsPerPage - 1) / itemsPerPage).coerceAtLeast(1)
                val pagerState = rememberPagerState(pageCount = { pageCount })
                Column(
                    modifier = Modifier.fillMaxSize(),
                    verticalArrangement = Arrangement.SpaceBetween,
                ) {
                HorizontalPager(
                    state = pagerState,
                    modifier = Modifier.weight(1f).fillMaxWidth(),
                ) { page ->
                    val startIdx = page * itemsPerPage
                    val hasFolderFirst = systemFolderApps.isNotEmpty()
                    val slotsOnPage = mutableListOf<LaunchableApp?>()
                    for (slot in startIdx until (startIdx + itemsPerPage).coerceAtMost(totalSlots)) {
                        if (hasFolderFirst && slot == 0) {
                            slotsOnPage.add(null)
                        } else {
                            val appIdx = if (hasFolderFirst) slot - 1 else slot
                            if (appIdx in homeApps.indices) {
                                slotsOnPage.add(homeApps[appIdx])
                            }
                        }
                    }

                    LazyVerticalGrid(
                        columns = GridCells.Fixed(effectiveCols),
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                        modifier = Modifier.fillMaxSize(),
                    ) {
                        items(slotsOnPage.size) { idx ->
                            val item = slotsOnPage[idx]
                            if (item == null) {
                                SystemFolderIcon(
                                    previewApps = systemFolderApps.take(4),
                                    iconSize = iconScale.sizeDp,
                                    tileShape = tileShape,
                                    labelColor = onWallText,
                                    lightWallpaper = wallpaper.isLight,
                                    onClick = { showSystemFolder = true },
                                )
                            } else {
                                TabletAppIcon(
                                    app = item,
                                    iconSize = iconScale.sizeDp,
                                    tileShape = tileShape,
                                    labelColor = onWallText,
                                    lightWallpaper = wallpaper.isLight,
                                    onClick = { launchPkg(item.packageName) },
                                    onLongClick = { contextMenuApp = item },
                                )
                            }
                        }
                    }
                }

                // Subtle page indicator dots when > 1 page
                if (pageCount > 1) {
                    Row(
                        modifier = Modifier.fillMaxWidth().padding(top = 6.dp),
                        horizontalArrangement = Arrangement.Center,
                    ) {
                        repeat(pageCount) { idx ->
                            val active = pagerState.currentPage == idx
                            Box(
                                modifier = Modifier
                                    .padding(horizontal = 4.dp)
                                    .size(if (active) 7.dp else 5.dp)
                                    .clip(CircleShape)
                                    .background(if (active) onWallText else onWallMuted.copy(alpha = 0.45f))
                            )
                        }
                    }
                }
                }
            }

            // Bottom Floating Translucent Tablet Dock (Unified adaptive shape + frosted pill!)
            Box(modifier = Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
                Surface(
                    color = glassBg,
                    shape = RoundedCornerShape(22.dp),
                    border = BorderStroke(0.5.dp, glassBorder),
                ) {
                    Row(
                        modifier = Modifier.padding(horizontal = 12.dp, vertical = 7.dp),
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        dockApps.take(if (isPortrait) 4 else 5).forEach { app ->
                            DockNativeAppButton(
                                app = app,
                                tileShape = tileShape,
                                onClick = { launchPkg(app.packageName) },
                                onLongClick = { contextMenuApp = app },
                            )
                        }
                        if (dockApps.isNotEmpty()) {
                            Box(
                                modifier = Modifier
                                    .width(1.dp)
                                    .height(28.dp)
                                    .background(glassBorder)
                            )
                        }
                        // All Apps Drawer trigger (unified shape!)
                        Box(
                            modifier = Modifier
                                .size(44.dp)
                                .clip(tileShape)
                                .background(if (wallpaper.isLight) Color(0x18141923) else Color(0x26FFFFFF))
                                .clickable {
                                    apps = queryLaunchableApps(pm, ctx.packageName)
                                    drawerFilter = "All"
                                    showDrawer = true
                                },
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(
                                Icons.Rounded.Apps,
                                contentDescription = "All apps",
                                tint = onWallText,
                                modifier = Modifier.size(22.dp),
                            )
                        }
                    }
                }
            }
        }

        // 3. Translucent "System" Folder Popup (Inspired by MuMu 12 & Pixel Tablet folders)
        if (showSystemFolder) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(Color(0x88080A0E))
                    .clickable { showSystemFolder = false },
                contentAlignment = Alignment.Center,
            ) {
                Surface(
                    color = Color(0xEA1C2028),
                    shape = RoundedCornerShape(18.dp),
                    border = BorderStroke(1.dp, BorderSubtle),
                    modifier = Modifier
                        .widthIn(min = 340.dp, max = 480.dp)
                        .heightIn(max = 420.dp)
                        .clickable(enabled = false) {},
                ) {
                    Column(
                        modifier = Modifier.padding(20.dp),
                        verticalArrangement = Arrangement.spacedBy(14.dp),
                    ) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text("System", color = TextPrimary, fontSize = 17.sp, fontWeight = FontWeight.SemiBold)
                            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                TextButton(
                                    onClick = {
                                        runCatching {
                                            ctx.startActivity(
                                                Intent(Settings.ACTION_HOME_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                                            )
                                        }
                                    }
                                ) {
                                    Text("Switch Launcher", color = AccentBlue, fontSize = 12.sp)
                                }
                                IconButton(onClick = { showSystemFolder = false }, modifier = Modifier.size(32.dp)) {
                                    Icon(Icons.Rounded.Close, contentDescription = "Close folder", tint = TextMuted)
                                }
                            }
                        }

                        LazyVerticalGrid(
                            columns = GridCells.Fixed(4),
                            verticalArrangement = Arrangement.spacedBy(16.dp),
                            horizontalArrangement = Arrangement.spacedBy(12.dp),
                            modifier = Modifier.fillMaxWidth().heightIn(max = 310.dp),
                        ) {
                            items(systemFolderApps, key = { it.packageName }) { app ->
                                TabletAppIcon(
                                    app = app,
                                    iconSize = 46.dp,
                                    onClick = { launchPkg(app.packageName) },
                                    onLongClick = { contextMenuApp = app },
                                )
                            }
                        }
                    }
                }
            }
        }

        // 4. Full Searchable App Drawer Overlay
        if (showDrawer) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(Color(0xF012151B))
                    .statusBarsPadding()
                    .navigationBarsPadding()
                    .padding(horizontal = 28.dp, vertical = 20.dp),
            ) {
                Column(modifier = Modifier.fillMaxSize(), verticalArrangement = Arrangement.spacedBy(14.dp)) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(
                            if (drawerFilter == "Games") "Games" else "All Apps",
                            color = TextPrimary,
                            fontSize = 20.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                            listOf("All", "Games", "Recent").forEach { tab ->
                                val active = drawerFilter == tab
                                Surface(
                                    color = if (active) AccentBlue else SurfaceDark,
                                    shape = RoundedCornerShape(8.dp),
                                    border = BorderStroke(1.dp, if (active) AccentBlue else BorderDark),
                                    modifier = Modifier.clickable { drawerFilter = tab },
                                ) {
                                    Text(
                                        tab,
                                        color = if (active) Color(0xFF0A1016) else TextPrimary,
                                        fontSize = 12.5.sp,
                                        fontWeight = FontWeight.Medium,
                                        modifier = Modifier.padding(horizontal = 12.dp, vertical = 6.dp),
                                    )
                                }
                            }
                            IconButton(onClick = { showDrawer = false }) {
                                Icon(Icons.Rounded.Close, contentDescription = "Close Drawer", tint = TextPrimary)
                            }
                        }
                    }

                    OutlinedTextField(
                        value = searchQuery,
                        onValueChange = { searchQuery = it },
                        placeholder = { Text("Search installed apps and games…", color = TextMuted) },
                        leadingIcon = { Icon(Icons.Rounded.Search, contentDescription = null, tint = TextMuted) },
                        singleLine = true,
                        shape = RoundedCornerShape(10.dp),
                        modifier = Modifier.fillMaxWidth(),
                    )

                    val filtered = remember(visibleApps, drawerFilter, searchQuery, recentPkgs) {
                        val base = when (drawerFilter) {
                            "Games" -> visibleApps.filter { it.isGame }
                            "Recent" -> recentPkgs.mapNotNull { pkg -> visibleApps.find { it.packageName == pkg } }
                            else -> visibleApps
                        }
                        if (searchQuery.isBlank()) base
                        else base.filter {
                            it.label.contains(searchQuery, ignoreCase = true) ||
                                it.packageName.contains(searchQuery, ignoreCase = true)
                        }
                    }

                    if (filtered.isEmpty()) {
                        Box(modifier = Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                            Text(
                                if (drawerFilter == "Games") "Install a game APK from AetherDroid Desktop to see it here."
                                else "No matching applications found.",
                                color = TextMuted,
                                fontSize = 14.sp,
                            )
                        }
                    } else {
                        LazyVerticalGrid(
                            columns = GridCells.Adaptive(minSize = 104.dp),
                            verticalArrangement = Arrangement.spacedBy(16.dp),
                            horizontalArrangement = Arrangement.spacedBy(12.dp),
                            modifier = Modifier.fillMaxSize(),
                        ) {
                            items(filtered, key = { it.packageName }) { app ->
                                TabletAppIcon(
                                    app = app,
                                    iconSize = iconScale.sizeDp,
                                    onClick = { launchPkg(app.packageName) },
                                    onLongClick = { contextMenuApp = app },
                                )
                            }
                        }
                    }
                }
            }
        }

        // 5. Home Settings & Wallpaper Picker Modal (Persistent via SharedPreferences)
        if (showCustomize) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(Color(0x8A080A0E))
                    .clickable { showCustomize = false },
                contentAlignment = Alignment.Center,
            ) {
                Surface(
                    color = SurfaceDark,
                    shape = RoundedCornerShape(16.dp),
                    border = BorderStroke(1.dp, BorderDark),
                    modifier = Modifier
                        .widthIn(max = 460.dp)
                        .fillMaxWidth(0.92f)
                        .heightIn(max = 540.dp)
                        .clickable(enabled = false) {},
                ) {
                    Column(
                        modifier = Modifier
                            .verticalScroll(rememberScrollState())
                            .padding(20.dp),
                        verticalArrangement = Arrangement.spacedBy(16.dp),
                    ) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text("Home settings", color = TextPrimary, fontSize = 17.sp, fontWeight = FontWeight.SemiBold)
                            IconButton(onClick = { showCustomize = false }, modifier = Modifier.size(32.dp)) {
                                Icon(Icons.Rounded.Close, contentDescription = "Close", tint = TextMuted)
                            }
                        }

                        // Wallpaper selector
                        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            Text("Wallpaper", color = TextMuted, fontSize = 12.5.sp, fontWeight = FontWeight.Medium)
                            Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                                WallpaperStyle.entries.forEach { st ->
                                    val selected = wallpaper == st
                                    Column(
                                        horizontalAlignment = Alignment.CenterHorizontally,
                                        verticalArrangement = Arrangement.spacedBy(4.dp),
                                        modifier = Modifier
                                            .weight(1f)
                                            .clickable {
                                                wallpaper = st
                                                prefs.edit().putString("wallpaper", st.id).apply()
                                            },
                                    ) {
                                        Box(
                                            modifier = Modifier
                                                .fillMaxWidth()
                                                .height(52.dp)
                                                .clip(RoundedCornerShape(10.dp))
                                                .background(Brush.linearGradient(listOf(st.swatchA, st.swatchB)))
                                                .border(
                                                    width = if (selected) 2.dp else 1.dp,
                                                    color = if (selected) AccentBlue else BorderDark,
                                                    shape = RoundedCornerShape(10.dp),
                                                ),
                                        )
                                        Text(
                                            st.label,
                                            color = if (selected) TextPrimary else TextMuted,
                                            fontSize = 11.sp,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                    }
                                }
                            }
                        }

                        // Grid size
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text("Home grid", color = TextPrimary, fontSize = 13.5.sp)
                            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                GridPreset.entries.forEach { gp ->
                                    val active = gridPreset == gp
                                    Surface(
                                        color = if (active) AccentBlue else BgDark,
                                        shape = RoundedCornerShape(7.dp),
                                        border = BorderStroke(1.dp, if (active) AccentBlue else BorderDark),
                                        modifier = Modifier.clickable {
                                            gridPreset = gp
                                            prefs.edit().putString("grid", gp.id).apply()
                                        },
                                    ) {
                                        Text(
                                            gp.label,
                                            color = if (active) Color(0xFF0A1016) else TextPrimary,
                                            fontSize = 12.sp,
                                            modifier = Modifier.padding(horizontal = 10.dp, vertical = 5.dp),
                                        )
                                    }
                                }
                            }
                        }

                        // Icon shape selector (Unified Adaptive Masking)
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text("Icon shape", color = TextPrimary, fontSize = 13.5.sp)
                            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                IconShape.entries.forEach { sh ->
                                    val active = iconShape == sh
                                    Surface(
                                        color = if (active) AccentBlue else BgDark,
                                        shape = RoundedCornerShape(7.dp),
                                        border = BorderStroke(1.dp, if (active) AccentBlue else BorderDark),
                                        modifier = Modifier.clickable {
                                            iconShape = sh
                                            prefs.edit().putString("icon_shape", sh.id).apply()
                                        },
                                    ) {
                                        Text(
                                            sh.label,
                                            color = if (active) Color(0xFF0A1016) else TextPrimary,
                                            fontSize = 12.sp,
                                            modifier = Modifier.padding(horizontal = 10.dp, vertical = 5.dp),
                                        )
                                    }
                                }
                            }
                        }

                        // Icon size
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text("Icon size", color = TextPrimary, fontSize = 13.5.sp)
                            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                IconScale.entries.forEach { sc ->
                                    val active = iconScale == sc
                                    Surface(
                                        color = if (active) AccentBlue else BgDark,
                                        shape = RoundedCornerShape(7.dp),
                                        border = BorderStroke(1.dp, if (active) AccentBlue else BorderDark),
                                        modifier = Modifier.clickable {
                                            iconScale = sc
                                            prefs.edit().putString("icon_scale", sc.id).apply()
                                        },
                                    ) {
                                        Text(
                                            sc.label,
                                            color = if (active) Color(0xFF0A1016) else TextPrimary,
                                            fontSize = 12.sp,
                                            modifier = Modifier.padding(horizontal = 10.dp, vertical = 5.dp),
                                        )
                                    }
                                }
                            }
                        }

                        HorizontalDivider(color = BorderDark)

                        // Show/hide legacy telephony & search clutter
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Column(modifier = Modifier.weight(1f)) {
                                Text("Show hidden legacy apps", color = TextPrimary, fontSize = 13.5.sp)
                                Text("Phone, Messaging, Contacts, legacy Search", color = TextMuted, fontSize = 11.5.sp)
                            }
                            Switch(
                                checked = showHiddenLegacy,
                                onCheckedChange = {
                                    showHiddenLegacy = it
                                    prefs.edit().putBoolean("show_hidden_legacy", it).apply()
                                },
                            )
                        }

                        // Stock AOSP Launcher Fallback
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text(
                                if (hasPlayStore) "AetherOS · Gaming Edition" else "Default home app",
                                color = TextMuted,
                                fontSize = 13.sp,
                            )
                            OutlinedButton(
                                onClick = {
                                    runCatching {
                                        ctx.startActivity(
                                            Intent(Settings.ACTION_HOME_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                                        )
                                    }
                                },
                                shape = RoundedCornerShape(8.dp),
                                border = BorderStroke(1.dp, BorderDark),
                            ) {
                                Text("Switch to Stock AOSP", color = TextPrimary, fontSize = 12.5.sp)
                            }
                        }
                    }
                }
            }
        }

        // 6. Long-Press App Context Menu (Open, Pin/Unpin Dock, Rearrange, App Info, Uninstall)
        contextMenuApp?.let { app ->
            val inDock = app.packageName in dockSet
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(Color(0x80080A0E))
                    .clickable { contextMenuApp = null },
                contentAlignment = Alignment.Center,
            ) {
                Surface(
                    color = SurfaceDark,
                    shape = RoundedCornerShape(14.dp),
                    border = BorderStroke(1.dp, BorderDark),
                    modifier = Modifier.width(290.dp).clickable(enabled = false) {},
                ) {
                    Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                            modifier = Modifier.padding(horizontal = 6.dp, vertical = 6.dp),
                        ) {
                            if (app.icon != null) {
                                Image(
                                    bitmap = app.icon,
                                    contentDescription = app.label,
                                    modifier = Modifier.size(32.dp).clip(RoundedCornerShape(8.dp)),
                                )
                            }
                            Column {
                                Text(app.label, color = TextPrimary, fontSize = 14.5.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                Text(app.packageName, color = TextMuted, fontSize = 11.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                            }
                        }
                        HorizontalDivider(color = BorderDark)
                        ContextMenuRow(Icons.Rounded.PlayArrow, "Open") {
                            contextMenuApp = null
                            launchPkg(app.packageName)
                        }
                        ContextMenuRow(
                            if (inDock) Icons.Rounded.BookmarkRemove else Icons.Rounded.PushPin,
                            if (inDock) "Remove from dock" else "Pin to dock"
                        ) {
                            toggleDockPin(app.packageName)
                            contextMenuApp = null
                        }
                        if (!inDock && app.packageName !in systemFolderSet) {
                            ContextMenuRow(Icons.Rounded.ArrowBack, "Move left") {
                                moveHomeApp(app.packageName, -1)
                                contextMenuApp = null
                            }
                            ContextMenuRow(Icons.Rounded.ArrowForward, "Move right") {
                                moveHomeApp(app.packageName, +1)
                                contextMenuApp = null
                            }
                        }
                        ContextMenuRow(Icons.Rounded.Info, "App info") {
                            contextMenuApp = null
                            openAppInfo(app.packageName)
                        }
                        if (!app.isSystem) {
                            ContextMenuRow(Icons.Rounded.DeleteOutline, "Uninstall", Color(0xFFF87171)) {
                                contextMenuApp = null
                                requestUninstall(app.packageName)
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun AtmosphericTabletWallpaper(style: WallpaperStyle, modifier: Modifier = Modifier) {
    if (style.drawableRes != null) {
        Box(modifier = modifier) {
            Image(
                painter = androidx.compose.ui.res.painterResource(id = style.drawableRes),
                contentDescription = null,
                contentScale = ContentScale.Crop,
                modifier = Modifier.fillMaxSize(),
            )
            // Subtle edge scrim tuned for Dark vs Light (Glacier) legibility
            val scrim = if (style.isLight) {
                Brush.verticalGradient(
                    0.0f to Color(0x18FFFFFF),
                    0.5f to Color.Transparent,
                    1.0f to Color(0x20D4E2F0),
                )
            } else {
                Brush.verticalGradient(
                    0.0f to Color(0x380A0D12),
                    0.28f to Color.Transparent,
                    0.74f to Color.Transparent,
                    1.0f to Color(0x4C0A0D12),
                )
            }
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(scrim)
            )
        }
        return
    }
    Box(modifier = modifier.background(Brush.verticalGradient(listOf(style.swatchA, style.swatchB))))
}

/**
 * Modern One UI / Pixel-Tablet adaptive icon override ONLY for dated stock AOSP utilities
 * (Settings, Files, Gallery, Clock, Calculator, Camera, Music). Never alters Google Play, Chrome,
 * YouTube, or third-party game icons!
 */
@Composable
private fun ModernAppIconContent(app: LaunchableApp, iconSize: Dp) {
    val pkg = app.packageName.lowercase(Locale.getDefault())
    val modernOverride: Pair<androidx.compose.ui.graphics.vector.ImageVector, List<Color>>? =
        if (!app.isSystem || pkg.startsWith("com.google.") || pkg == "com.android.vending" || pkg == "com.android.chrome") {
            null
        } else when {
            pkg.contains("settings") -> Icons.Rounded.Settings to listOf(Color(0xFF475569), Color(0xFF334155))
            pkg.contains("documentsui") || pkg.contains("files") -> Icons.Rounded.Folder to listOf(Color(0xFF38BDF8), Color(0xFF0284C7))
            pkg.contains("gallery") -> Icons.Rounded.PhotoLibrary to listOf(Color(0xFFF472B6), Color(0xFFDB2777))
            pkg.contains("deskclock") || pkg.contains("clock") -> Icons.Rounded.Schedule to listOf(Color(0xFF60A5FA), Color(0xFF2563EB))
            pkg.contains("calculator") -> Icons.Rounded.Calculate to listOf(Color(0xFF34D399), Color(0xFF059669))
            pkg.contains("camera") -> Icons.Rounded.PhotoCamera to listOf(Color(0xFF64748B), Color(0xFF1E293B))
            pkg.contains("music") -> Icons.Rounded.MusicNote to listOf(Color(0xFFA78BFA), Color(0xFF7C3AED))
            pkg.contains("calendar") -> Icons.Rounded.CalendarToday to listOf(Color(0xFF38BDF8), Color(0xFF0369A1))
            else -> null
        }

    if (modernOverride != null) {
        val (vec, grad) = modernOverride
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(Brush.linearGradient(grad)),
            contentAlignment = Alignment.Center,
        ) {
            Icon(vec, contentDescription = app.label, tint = Color.White, modifier = Modifier.size(iconSize * 0.52f))
        }
    } else if (app.icon != null) {
        Image(
            bitmap = app.icon,
            contentDescription = app.label,
            contentScale = ContentScale.Crop,
            modifier = Modifier.fillMaxSize(),
        )
    } else {
        // Distinctive category-matched vector adaptive icon fallback when no APK bitmap is attached (e.g., offline QA fixture)
        val (vec, grad) = when {
            pkg == "com.android.vending" || pkg.contains("store") ->
                Icons.Rounded.ShoppingBag to listOf(Color(0xFF0EA5E9), Color(0xFF0369A1))
            pkg.contains("firefox") || pkg.contains("chrome") || pkg.contains("browser") ->
                Icons.Rounded.Language to listOf(Color(0xFFF97316), Color(0xFFEA580C))
            pkg.contains("note") ->
                Icons.Rounded.Description to listOf(Color(0xFFF59E0B), Color(0xFFD97706))
            pkg.contains("mindustry") ->
                Icons.Rounded.PrecisionManufacturing to listOf(Color(0xFF14B8A6), Color(0xFF0F766E))
            pkg.contains("tactics") || pkg.contains("strategy") ->
                Icons.Rounded.Shield to listOf(Color(0xFF8B5CF6), Color(0xFF5B21B6))
            app.isGame ->
                Icons.Rounded.SportsEsports to listOf(Color(0xFF3B82F6), Color(0xFF1D4ED8))
            else ->
                Icons.Rounded.Apps to listOf(Color(0xFF475569), Color(0xFF334155))
        }
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(Brush.linearGradient(grad)),
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                vec,
                contentDescription = app.label,
                tint = Color.White,
                modifier = Modifier.size(iconSize * 0.52f),
            )
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun TabletAppIcon(
    app: LaunchableApp,
    iconSize: Dp,
    tileShape: RoundedCornerShape = RoundedCornerShape(percent = 28),
    labelColor: Color = TextPrimary,
    lightWallpaper: Boolean = false,
    onClick: () -> Unit,
    onLongClick: () -> Unit,
) {
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier
            .semantics { contentDescription = app.label }
            .clip(RoundedCornerShape(12.dp))
            .combinedClickable(onClick = onClick, onLongClick = onLongClick)
            .padding(vertical = 4.dp, horizontal = 4.dp),
    ) {
        Box(
            modifier = Modifier
                .size(iconSize)
                .clip(tileShape)
                .background(if (lightWallpaper) Color(0xCCFFFFFF) else Color(0x38202632)),
            contentAlignment = Alignment.Center,
        ) {
            ModernAppIconContent(app = app, iconSize = iconSize)
        }
        Text(
            text = app.label,
            color = labelColor,
            fontSize = 11.5.sp,
            fontWeight = FontWeight.Medium,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            textAlign = TextAlign.Center,
            style = TextStyle(
                shadow = if (lightWallpaper) null else Shadow(
                    color = Color(0x80000000),
                    offset = Offset(0f, 1f),
                    blurRadius = 3f,
                )
            ),
        )
    }
}

@Composable
private fun SystemFolderIcon(
    previewApps: List<LaunchableApp>,
    iconSize: Dp,
    tileShape: RoundedCornerShape = RoundedCornerShape(percent = 28),
    labelColor: Color = TextPrimary,
    lightWallpaper: Boolean = false,
    onClick: () -> Unit,
) {
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier
            .clip(RoundedCornerShape(12.dp))
            .clickable(onClick = onClick)
            .padding(vertical = 4.dp, horizontal = 4.dp),
    ) {
        Box(
            modifier = Modifier
                .size(iconSize)
                .clip(tileShape)
                .background(if (lightWallpaper) Color(0xCCEEF3FA) else Color(0x701B212C))
                .border(0.5.dp, if (lightWallpaper) BorderSubtleLight else BorderSubtle, tileShape)
                .padding(5.dp),
        ) {
            Column(
                modifier = Modifier.fillMaxSize(),
                verticalArrangement = Arrangement.spacedBy(3.dp),
            ) {
                for (row in 0..1) {
                    Row(
                        modifier = Modifier.weight(1f).fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(3.dp),
                    ) {
                        for (col in 0..1) {
                            val idx = row * 2 + col
                            val mini = previewApps.getOrNull(idx)
                            Box(
                                modifier = Modifier
                                    .weight(1f)
                                    .fillMaxHeight()
                                    .clip(RoundedCornerShape(5.dp))
                                    .background(if (lightWallpaper) Color(0x18141923) else Color(0x28FFFFFF)),
                                contentAlignment = Alignment.Center,
                            ) {
                                if (mini?.icon != null) {
                                    Image(
                                        bitmap = mini.icon,
                                        contentDescription = null,
                                        contentScale = ContentScale.Crop,
                                        modifier = Modifier.fillMaxSize(),
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
        Text(
            text = "System Tools",
            color = labelColor,
            fontSize = 11.5.sp,
            fontWeight = FontWeight.Medium,
            maxLines = 1,
            style = TextStyle(
                shadow = if (lightWallpaper) null else Shadow(
                    color = Color(0x80000000),
                    offset = Offset(0f, 1f),
                    blurRadius = 3f,
                )
            ),
        )
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun DockNativeAppButton(
    app: LaunchableApp,
    tileShape: RoundedCornerShape = RoundedCornerShape(percent = 28),
    onClick: () -> Unit,
    onLongClick: () -> Unit,
) {
    Box(
        modifier = Modifier
            .size(44.dp)
            .clip(tileShape)
            .background(Color(0x24FFFFFF))
            .combinedClickable(onClick = onClick, onLongClick = onLongClick),
        contentAlignment = Alignment.Center,
    ) {
        ModernAppIconContent(app = app, iconSize = 44.dp)
    }
}

@Composable
private fun ContextMenuRow(
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    label: String,
    tint: Color = TextPrimary,
    onClick: () -> Unit,
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(8.dp))
            .clickable(onClick = onClick)
            .padding(horizontal = 10.dp, vertical = 9.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Icon(icon, contentDescription = null, tint = tint, modifier = Modifier.size(18.dp))
        Text(label, color = tint, fontSize = 13.5.sp)
    }
}
