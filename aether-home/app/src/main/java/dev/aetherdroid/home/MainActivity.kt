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
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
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
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.aetherdroid.home.model.AppEntry
import dev.aetherdroid.home.model.IconShapeStyle
import dev.aetherdroid.home.shortcuts.AppShortcutProvider
import dev.aetherdroid.home.state.WorkspaceRepository
import dev.aetherdroid.home.widgets.WidgetHostController
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

private val BgDark = Color(0xFF14171D)
private val SurfaceDark = Color(0xFF1E222A)
private val SurfaceGlass = Color(0xB4151920)
private val SurfaceGlassLight = Color(0xCCF4F7FB)
private val BorderSubtle = Color(0x26FFFFFF)
private val BorderDark = Color(0xFF2D333E)
private val AccentBlue = Color(0xFF36A9F4)
private val TextPrimary = Color(0xFFF3F5F8)
private val TextMuted = Color(0xFFA2ABB8)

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
    ObsidianSilk("obsidian", "Obsidian Silk", R.drawable.wallpaper_aether_obsidian, false, Color(0xFF101319), Color(0xFF3A4B63)),
    AlpineDusk("alpine", "Alpine Dusk", R.drawable.wallpaper_aether_alpine, false, Color(0xFF1A2840), Color(0xFF476484)),
    StudioFold("studio", "Studio Fold", R.drawable.wallpaper_aether_studio, false, Color(0xFF1E2126), Color(0xFF3B4049)),
    DaylightMist("daylight", "Daylight Mist", null, true, Color(0xFFEAF0F7), Color(0xFFC8DCF0)),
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
        when {
            intent.getBooleanExtra("open_drawer", false) -> {
                folderTrigger.value = false
                customizeTrigger.value = false
                drawerTrigger.value = true
            }
            intent.getBooleanExtra("open_folder", false) -> {
                drawerTrigger.value = false
                customizeTrigger.value = false
                folderTrigger.value = true
            }
            intent.getBooleanExtra("open_customize", false) -> {
                drawerTrigger.value = false
                folderTrigger.value = false
                customizeTrigger.value = true
            }
        }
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
            val rawLabel = runCatching { ri.loadLabel(pm).toString() }.getOrDefault("")
            val safeLabel = AppEntry(packageName = pkg, rawLabel = rawLabel).displayLabel
            LaunchableApp(
                packageName = pkg,
                label = safeLabel,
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
private fun AetherTabletHome(
    drawerTrigger: MutableState<Boolean>,
    folderTrigger: MutableState<Boolean>,
    customizeTrigger: MutableState<Boolean>,
) {
    val ctx = LocalContext.current
    val pm = ctx.packageManager
    val prefs = remember { ctx.getSharedPreferences("aether_home_v6", Context.MODE_PRIVATE) }
    val scope = rememberCoroutineScope()
    val widgetController = remember { WidgetHostController(ctx) }
    val widgetProviderCount = remember { widgetController.installedProviders().size }

    var apps by remember { mutableStateOf<List<LaunchableApp>>(emptyList()) }
    var refreshGen by remember { mutableStateOf(0L) }
    fun refreshAppsAsync() {
        val gen = ++refreshGen
        scope.launch {
            val loaded = withContext(Dispatchers.IO) { queryLaunchableApps(pm, ctx.packageName) }
            if (gen == refreshGen) {
                apps = loaded
            }
        }
    }
    LaunchedEffect(Unit) {
        refreshAppsAsync()
    }

    var showHiddenLegacy by remember { mutableStateOf(prefs.getBoolean("show_hidden_legacy", false)) }
    var wallpaper by remember {
        val saved = prefs.getString("wallpaper", WallpaperStyle.ObsidianSilk.id)
        mutableStateOf(WallpaperStyle.entries.find { it.id == saved } ?: WallpaperStyle.ObsidianSilk)
    }
    var gridPreset by remember {
        val saved = prefs.getString("grid", GridPreset.Standard6x4.id)
        mutableStateOf(GridPreset.entries.find { it.id == saved } ?: GridPreset.Standard6x4)
    }
    var iconScale by remember {
        val saved = prefs.getString("icon_scale", IconScale.Medium.id)
        mutableStateOf(IconScale.entries.find { it.id == saved } ?: IconScale.Medium)
    }
    var iconShape by remember {
        val saved = prefs.getString("icon_shape", IconShapeStyle.Squircle.id)
        mutableStateOf(IconShapeStyle.entries.find { it.id == saved } ?: IconShapeStyle.Squircle)
    }
    var customOrder by remember {
        val saved = prefs.getString("app_order", "") ?: ""
        mutableStateOf(saved.split(",").filter { it.isNotBlank() })
    }
    var dockPkgs by remember {
        val saved = prefs.getString("dock_pkgs", null)
        mutableStateOf(saved?.split(",")?.filter { it.isNotBlank() } ?: emptyList())
    }
    LaunchedEffect(apps) {
        if (dockPkgs.isEmpty() && apps.isNotEmpty() && prefs.getString("dock_pkgs", null) == null) {
            dockPkgs = listOf("com.android.vending", "chrome", "browser", "documentsui", "files", "settings")
                .mapNotNull { kw ->
                    apps.firstOrNull {
                        it.packageName == kw ||
                            (it.packageName.contains(kw, ignoreCase = true) && it.packageName !in LEGACY_HIDDEN_PACKAGES)
                    }?.packageName
                }
                .distinct()
                .take(4)
        }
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

    // Build home screen pages: first slot on page 0 is the translucent "System" folder (if non-empty)
    val itemsPerPage = (gridPreset.cols * (gridPreset.rows - 1)).coerceAtLeast(8)
    val totalSlots = homeApps.size + if (systemFolderApps.isNotEmpty()) 1 else 0
    val pageCount = ((totalSlots + itemsPerPage - 1) / itemsPerPage).coerceAtLeast(1)
    val pagerState = rememberPagerState(pageCount = { pageCount })

    Box(
        modifier = Modifier
            .fillMaxSize()
            .pointerInput(Unit) {
                detectVerticalDragGestures { _, dragAmount ->
                    if (dragAmount < -36f && !showDrawer && !showSystemFolder && !showCustomize) {
                        refreshAppsAsync()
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
                .padding(horizontal = 32.dp, vertical = 18.dp),
            verticalArrangement = Arrangement.SpaceBetween,
        ) {
            // Top Pixel-Tablet / MuMu 12 Glance Row
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.Top,
            ) {
                Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(
                        text = timeStr,
                        color = TextPrimary,
                        fontSize = 38.sp,
                        fontWeight = FontWeight.Light,
                        letterSpacing = (-1.0).sp,
                        style = TextStyle(
                            shadow = Shadow(
                                color = Color(0x66000000),
                                offset = Offset(0f, 2f),
                                blurRadius = 8f,
                            )
                        ),
                    )
                    Text(
                        text = dateStr,
                        color = Color(0xD9E4E9F2),
                        fontSize = 13.5.sp,
                        fontWeight = FontWeight.Normal,
                        style = TextStyle(
                            shadow = Shadow(
                                color = Color(0x55000000),
                                offset = Offset(0f, 1f),
                                blurRadius = 4f,
                            )
                        ),
                    )
                }

                // Subtle top-right quick pills (Search + Customize) — quiet and refined
                Row(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Surface(
                        color = SurfaceGlass,
                        shape = RoundedCornerShape(10.dp),
                        border = BorderStroke(1.dp, BorderSubtle),
                        modifier = Modifier.clickable {
                            refreshAppsAsync()
                            drawerFilter = "All"
                            showDrawer = true
                        },
                    ) {
                        Row(
                            modifier = Modifier.padding(horizontal = 12.dp, vertical = 7.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            Icon(Icons.Rounded.Search, contentDescription = "Search apps", tint = TextMuted, modifier = Modifier.size(16.dp))
                            Text("Search apps", color = TextMuted, fontSize = 12.5.sp)
                        }
                    }

                    Surface(
                        color = SurfaceGlass,
                        shape = RoundedCornerShape(10.dp),
                        border = BorderStroke(1.dp, BorderSubtle),
                        modifier = Modifier.clickable { showCustomize = true },
                    ) {
                        Box(modifier = Modifier.padding(7.dp)) {
                            Icon(Icons.Rounded.Tune, contentDescription = "Home settings", tint = TextPrimary, modifier = Modifier.size(18.dp))
                        }
                    }
                }
            }

            // Middle Multi-Page Real Tablet Icon Grid
            Column(
                modifier = Modifier
                    .weight(1f)
                    .fillMaxWidth()
                    .padding(top = 18.dp, bottom = 10.dp),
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
                            slotsOnPage.add(null) // null represents the translucent 2x2 System folder
                        } else {
                            val appIdx = if (hasFolderFirst) slot - 1 else slot
                            if (appIdx in homeApps.indices) {
                                slotsOnPage.add(homeApps[appIdx])
                            }
                        }
                    }

                    LazyVerticalGrid(
                        columns = GridCells.Fixed(gridPreset.cols),
                        verticalArrangement = Arrangement.spacedBy(18.dp),
                        horizontalArrangement = Arrangement.spacedBy(14.dp),
                        modifier = Modifier.fillMaxSize(),
                    ) {
                        items(slotsOnPage.size) { idx ->
                            val item = slotsOnPage[idx]
                            if (item == null) {
                                SystemFolderIcon(
                                    previewApps = systemFolderApps.take(4),
                                    iconSize = iconScale.sizeDp,
                                    onClick = { showSystemFolder = true },
                                )
                            } else {
                                TabletAppIcon(
                                    app = item,
                                    iconSize = iconScale.sizeDp,
                                    iconShape = iconShape,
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
                                    .background(if (active) TextPrimary else Color(0x66FFFFFF))
                            )
                        }
                    }
                }
            }

            // Bottom Floating Translucent Tablet Dock (Real native icons + All Apps button — zero duplicates!)
            Box(modifier = Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
                Surface(
                    color = SurfaceGlass,
                    shape = RoundedCornerShape(20.dp),
                    border = BorderStroke(1.dp, BorderSubtle),
                ) {
                    Row(
                        modifier = Modifier.padding(horizontal = 14.dp, vertical = 9.dp),
                        horizontalArrangement = Arrangement.spacedBy(14.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        dockApps.forEach { app ->
                            DockNativeAppButton(
                                app = app,
                                onClick = { launchPkg(app.packageName) },
                                onLongClick = { contextMenuApp = app },
                            )
                        }
                        if (dockApps.isNotEmpty()) {
                            Box(
                                modifier = Modifier
                                    .width(1.dp)
                                    .height(28.dp)
                                    .background(BorderSubtle)
                            )
                        }
                        // All Apps Drawer trigger
                        Box(
                            modifier = Modifier
                                .size(44.dp)
                                .clip(RoundedCornerShape(12.dp))
                                .background(Color(0x28FFFFFF))
                                .clickable {
                                    refreshAppsAsync()
                                    drawerFilter = "All"
                                    showDrawer = true
                                },
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(
                                Icons.Rounded.Apps,
                                contentDescription = "All apps",
                                tint = TextPrimary,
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
                            IconButton(onClick = { showSystemFolder = false }, modifier = Modifier.size(32.dp)) {
                                Icon(Icons.Rounded.Close, contentDescription = "Close folder", tint = TextMuted)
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
                                    iconShape = iconShape,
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
            Surface(
                color = Color(0xF711141B),
                modifier = Modifier.fillMaxSize(),
            ) {
                Box(
                    modifier = Modifier
                        .fillMaxSize()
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
                        else {
                            val entries = base.map { AppEntry(it.packageName, it.label, isGame = it.isGame, isSystem = it.isSystem, isUtility = it.isUtility) }
                            val byPkg = base.associateBy { it.packageName }
                            WorkspaceRepository.searchApps(entries, searchQuery).mapNotNull { byPkg[it.packageName] }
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
                                    iconShape = iconShape,
                                    onClick = { launchPkg(app.packageName) },
                                    onLongClick = { contextMenuApp = app },
                                )
                            }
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
                        .width(460.dp)
                        .clickable(enabled = false) {},
                ) {
                    Column(
                        modifier = Modifier.padding(20.dp),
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

                        // Icon shape (Squircle / Rounded / Circle / Soft Tile)
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text("Icon shape", color = TextPrimary, fontSize = 13.5.sp)
                            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                IconShapeStyle.entries.forEach { sh ->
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
                                            fontSize = 11.5.sp,
                                            modifier = Modifier.padding(horizontal = 8.dp, vertical = 5.dp),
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
                                if (hasPlayStore) "AetherOS · Gaming Edition ($widgetProviderCount widgets)"
                                else "Aether Home v0.9.0 ($widgetProviderCount widgets)",
                                color = TextMuted,
                                fontSize = 12.5.sp,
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

        // 6. Long-Press App Context Menu (Open, Deep App Shortcuts, Pin/Unpin Dock, Rearrange, App Info, Uninstall)
        contextMenuApp?.let { app ->
            val inDock = app.packageName in dockSet
            val deepShortcuts = remember(app.packageName) {
                AppShortcutProvider.queryShortcuts(ctx, app.packageName, limit = 3)
            }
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
                        // Icon shape (Squircle / Rounded / Circle / Soft Tile)
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text("Icon shape", color = TextPrimary, fontSize = 13.5.sp)
                            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                IconShapeStyle.entries.forEach { sh ->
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
                                            fontSize = 11.5.sp,
                                            modifier = Modifier.padding(horizontal = 8.dp, vertical = 5.dp),
                                        )
                                    }
                                }
                            }
                        }

                        HorizontalDivider(color = BorderDark)
                        ContextMenuRow(Icons.Rounded.PlayArrow, "Open") {
                            contextMenuApp = null
                            launchPkg(app.packageName)
                        }
                        deepShortcuts.forEach { sc ->
                            ContextMenuRow(Icons.Rounded.Bolt, sc.shortLabel, AccentBlue) {
                                contextMenuApp = null
                                AppShortcutProvider.launchShortcut(ctx, sc)
                            }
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
            // Subtle top/bottom vignette so clock, app labels, and dock always maintain crisp AA contrast
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(
                        Brush.verticalGradient(
                            0.0f to Color(0x400A0D12),
                            0.25f to Color.Transparent,
                            0.75f to Color.Transparent,
                            1.0f to Color(0x520A0D12),
                        )
                    )
            )
        }
        return
    }
    // Daylight Mist clean alabaster-pearl light tablet wallpaper
    Canvas(modifier = modifier) {
        val w = size.width
        val h = size.height
        drawRect(Brush.verticalGradient(listOf(Color(0xFFEAF0F7), Color(0xFFD8E4F2))))
        drawCircle(
            brush = Brush.radialGradient(
                colors = listOf(Color(0x99FFFFFF), Color.Transparent),
                center = Offset(w * 0.25f, h * 0.22f),
                radius = w * 0.62f,
            ),
            radius = w * 0.62f,
            center = Offset(w * 0.25f, h * 0.22f),
        )
        drawCircle(
            brush = Brush.radialGradient(
                colors = listOf(Color(0x558CC8F5), Color.Transparent),
                center = Offset(w * 0.80f, h * 0.78f),
                radius = w * 0.56f,
            ),
            radius = w * 0.56f,
            center = Offset(w * 0.80f, h * 0.78f),
        )
    }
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
        Icon(
            Icons.Rounded.Android,
            contentDescription = app.label,
            tint = AccentBlue,
            modifier = Modifier.size(iconSize * 0.56f),
        )
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun TabletAppIcon(
    app: LaunchableApp,
    iconSize: Dp,
    iconShape: IconShapeStyle = IconShapeStyle.Squircle,
    onClick: () -> Unit,
    onLongClick: () -> Unit,
) {
    val tileShape = RoundedCornerShape(iconSize * iconShape.cornerFraction)
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier
            .clip(RoundedCornerShape(12.dp))
            .combinedClickable(onClick = onClick, onLongClick = onLongClick)
            .padding(vertical = 4.dp, horizontal = 4.dp),
    ) {
        Box(
            modifier = Modifier
                .size(iconSize)
                .clip(tileShape)
                .background(Color(0x381E2430)),
            contentAlignment = Alignment.Center,
        ) {
            ModernAppIconContent(app = app, iconSize = iconSize)
        }
        Text(
            text = app.label,
            color = TextPrimary,
            fontSize = 11.5.sp,
            fontWeight = FontWeight.Medium,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            textAlign = TextAlign.Center,
            style = TextStyle(
                shadow = Shadow(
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
                .clip(RoundedCornerShape(13.dp))
                .background(Color(0x661C222D))
                .border(1.dp, BorderSubtle, RoundedCornerShape(13.dp))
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
                                    .clip(RoundedCornerShape(4.dp))
                                    .background(Color(0x28FFFFFF)),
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
            text = "System",
            color = TextPrimary,
            fontSize = 11.5.sp,
            fontWeight = FontWeight.Medium,
            maxLines = 1,
            style = TextStyle(
                shadow = Shadow(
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
    onClick: () -> Unit,
    onLongClick: () -> Unit,
) {
    Box(
        modifier = Modifier
            .size(44.dp)
            .clip(RoundedCornerShape(13.dp))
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
