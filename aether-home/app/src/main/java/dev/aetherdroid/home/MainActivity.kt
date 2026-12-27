package dev.aetherdroid.home

import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.drawable.BitmapDrawable
import android.graphics.drawable.Drawable
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

private val BgDark = Color(0xFF17191E)
private val SurfaceDark = Color(0xFF22252B)
private val BorderDark = Color(0xFF343840)
private val AccentBlue = Color(0xFF36A9F4)
private val TextPrimary = Color(0xFFF1F3F5)
private val TextMuted = Color(0xFF9AA3B0)

data class LaunchableApp(
    val packageName: String,
    val label: String,
    val isGame: Boolean,
    val icon: ImageBitmap?,
)

class MainActivity : ComponentActivity() {
    private val drawerTrigger = mutableStateOf(false)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(android.graphics.Color.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.dark(android.graphics.Color.parseColor("#CC0D1017")),
        )
        drawerTrigger.value = intent.getBooleanExtra("open_drawer", false)
        setContent {
            MaterialTheme(
                colorScheme = darkColorScheme(
                    background = BgDark,
                    surface = SurfaceDark,
                    primary = AccentBlue,
                    onPrimary = Color(0xFF0B1117),
                    onBackground = TextPrimary,
                    onSurface = TextPrimary,
                )
            ) {
                AetherHomeRoot(drawerTrigger = drawerTrigger)
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        if (intent.getBooleanExtra("open_drawer", false)) {
            drawerTrigger.value = true
        }
    }
}

private fun drawableToBitmap(drawable: Drawable, sizePx: Int = 96): ImageBitmap? = runCatching {
    if (drawable is BitmapDrawable && drawable.bitmap != null) {
        return drawable.bitmap.asImageBitmap()
    }
    val bmp = Bitmap.createBitmap(sizePx, sizePx, Bitmap.Config.ARGB_8888)
    val canvas = Canvas(bmp)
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
            val appInfo = ri.activityInfo.applicationInfo
            val isGame = (Build.VERSION.SDK_INT >= 26 && appInfo.category == ApplicationInfo.CATEGORY_GAME) ||
                @Suppress("DEPRECATION") ((appInfo.flags and ApplicationInfo.FLAG_IS_GAME) != 0) ||
                ri.activityInfo.packageName.contains("game", ignoreCase = true) ||
                ri.activityInfo.packageName.contains("pixeldungeon", ignoreCase = true)
            LaunchableApp(
                packageName = ri.activityInfo.packageName,
                label = ri.loadLabel(pm).toString(),
                isGame = isGame,
                icon = drawableToBitmap(ri.loadIcon(pm)),
            )
        }
        .sortedBy { it.label.lowercase(Locale.getDefault()) }
}

@Composable
private fun AetherHomeRoot(drawerTrigger: MutableState<Boolean>) {
    val ctx = LocalContext.current
    val pm = ctx.packageManager
    var apps by remember { mutableStateOf(queryLaunchableApps(pm, ctx.packageName)) }
    var recentPkgs by remember { mutableStateOf(listOf<String>()) }
    var favoritePkgs by remember { mutableStateOf(setOf<String>()) }
    var showDrawer by drawerTrigger
    var drawerFilter by remember { mutableStateOf("All") } // All | Games | Recent | Favorites
    var showToolsFolder by remember { mutableStateOf(false) }
    var searchQuery by remember { mutableStateOf("") }

    var now by remember { mutableStateOf(Date()) }
    LaunchedEffect(Unit) {
        while (true) {
            now = Date()
            delay(15_000)
        }
    }

    val timeStr = remember(now) { SimpleDateFormat("HH:mm", Locale.getDefault()).format(now) }
    val dateStr = remember(now) { SimpleDateFormat("EEEE, d MMMM", Locale.getDefault()).format(now) }

    fun launchPkg(pkg: String) {
        pm.getLaunchIntentForPackage(pkg)?.let { launch ->
            launch.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            ctx.startActivity(launch)
            recentPkgs = (listOf(pkg) + recentPkgs.filterNot { it == pkg }).take(8)
            showDrawer = false
            showToolsFolder = false
        }
    }

    fun launchFirstMatching(keywords: List<String>, fallbackAction: String? = null) {
        val hit = apps.firstOrNull { app ->
            keywords.any { k ->
                app.packageName.contains(k, ignoreCase = true) ||
                    app.label.contains(k, ignoreCase = true)
            }
        }
        if (hit != null) {
            launchPkg(hit.packageName)
        } else if (fallbackAction != null) {
            runCatching {
                ctx.startActivity(Intent(fallbackAction).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
            }
        }
    }

    Box(modifier = Modifier.fillMaxSize()) {
        // 1. Original Midnight-Blue Flowing Wave Wallpaper (zero watermarks, zero legacy clutter)
        Image(
            painter = painterResource(id = R.drawable.aether_home_wallpaper),
            contentDescription = null,
            contentScale = ContentScale.Crop,
            modifier = Modifier.fillMaxSize(),
        )

        // 2. Clean Top-Left Clock (matches target blueprint)
        Column(
            modifier = Modifier
                .align(Alignment.TopStart)
                .statusBarsPadding()
                .padding(start = 32.dp, top = 26.dp),
        ) {
            Text(
                text = timeStr,
                color = TextPrimary,
                fontSize = 36.sp,
                fontWeight = FontWeight.Bold,
                letterSpacing = (-0.5).sp,
            )
            Text(
                text = dateStr,
                color = Color(0xFFD2DCE8),
                fontSize = 14.sp,
                fontWeight = FontWeight.Normal,
            )
        }

        // 3. Centered 4-Tile Clean Shortcut Grid (Apps, Games, Files, Tools)
        Row(
            modifier = Modifier
                .align(Alignment.Center)
                .padding(horizontal = 24.dp),
            horizontalArrangement = Arrangement.spacedBy(26.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            HomeTile(
                label = "Apps",
                icon = Icons.Rounded.GridView,
                tileBg = Color(0xFF3B82F6),
                onClick = {
                    apps = queryLaunchableApps(pm, ctx.packageName)
                    drawerFilter = "All"
                    showDrawer = true
                },
            )
            HomeTile(
                label = "Games",
                icon = Icons.Rounded.SportsEsports,
                tileBg = Color(0xFF7C3AED),
                onClick = {
                    apps = queryLaunchableApps(pm, ctx.packageName)
                    drawerFilter = "Games"
                    showDrawer = true
                },
            )
            HomeTile(
                label = "Files",
                icon = Icons.Rounded.Folder,
                tileBg = Color(0xFFB45309), // WCAG AA 5.02:1 with white icon
                onClick = { launchFirstMatching(listOf("documentsui", "files", "file"), Settings.ACTION_INTERNAL_STORAGE_SETTINGS) },
            )
            HomeTile(
                label = "Tools",
                icon = Icons.Rounded.Build,
                tileBg = Color(0xFF5A6577),
                onClick = { showToolsFolder = true },
            )
        }

        // 4. Translucent Floating Bottom Dock (Settings, Browser, Gallery, Files, App Drawer)
        Row(
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .navigationBarsPadding()
                .padding(bottom = 22.dp)
                .clip(RoundedCornerShape(18.dp))
                .background(Color(0xB317191E))
                .border(1.dp, Color(0x28FFFFFF), RoundedCornerShape(18.dp))
                .padding(horizontal = 14.dp, vertical = 10.dp),
            horizontalArrangement = Arrangement.spacedBy(14.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            DockIcon(Icons.Rounded.Settings, "Settings", Color(0xFF6B7280)) {
                runCatching { ctx.startActivity(Intent(Settings.ACTION_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }
            }
            DockIcon(Icons.Rounded.Language, "Browser", Color(0xFF0EA5E9)) {
                launchFirstMatching(listOf("webview", "browser", "chrome", "firefox"))
            }
            DockIcon(Icons.Rounded.PhotoLibrary, "Gallery", Color(0xFF8B5CF6)) {
                launchFirstMatching(listOf("gallery", "photos", "media"))
            }
            DockIcon(Icons.Rounded.Folder, "Files", Color(0xFFB45309)) {
                launchFirstMatching(listOf("documentsui", "files"))
            }
            DockIcon(Icons.Rounded.Apps, "All Apps", Color(0xFF3B82F6)) {
                apps = queryLaunchableApps(pm, ctx.packageName)
                drawerFilter = "All"
                showDrawer = true
            }
        }

        // 5. Full Searchable App Drawer Overlay
        if (showDrawer) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(Color(0xEB13161C))
                    .statusBarsPadding()
                    .navigationBarsPadding()
                    .padding(24.dp),
            ) {
                Column(modifier = Modifier.fillMaxSize(), verticalArrangement = Arrangement.spacedBy(14.dp)) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(
                            if (drawerFilter == "Games") "Games" else "Applications",
                            color = TextPrimary,
                            fontSize = 22.sp,
                            fontWeight = FontWeight.Bold,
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
                                        color = if (active) Color(0xFF0B1117) else TextPrimary,
                                        fontSize = 13.sp,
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

                    val filtered = remember(apps, drawerFilter, searchQuery, recentPkgs, favoritePkgs) {
                        val base = when (drawerFilter) {
                            "Games" -> apps.filter { it.isGame }
                            "Recent" -> recentPkgs.mapNotNull { pkg -> apps.find { it.packageName == pkg } }
                            else -> apps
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
                            columns = GridCells.Adaptive(minSize = 112.dp),
                            verticalArrangement = Arrangement.spacedBy(16.dp),
                            horizontalArrangement = Arrangement.spacedBy(12.dp),
                            modifier = Modifier.fillMaxSize(),
                        ) {
                            items(filtered, key = { it.packageName }) { app ->
                                Column(
                                    horizontalAlignment = Alignment.CenterHorizontally,
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(12.dp))
                                        .clickable { launchPkg(app.packageName) }
                                        .padding(8.dp),
                                ) {
                                    Box(
                                        modifier = Modifier
                                            .size(56.dp)
                                            .clip(RoundedCornerShape(14.dp))
                                            .background(SurfaceDark)
                                            .border(1.dp, BorderDark, RoundedCornerShape(14.dp)),
                                        contentAlignment = Alignment.Center,
                                    ) {
                                        if (app.icon != null) {
                                            Image(
                                                bitmap = app.icon,
                                                contentDescription = app.label,
                                                modifier = Modifier.size(44.dp).clip(RoundedCornerShape(10.dp)),
                                            )
                                        } else {
                                            Icon(Icons.Rounded.Android, contentDescription = app.label, tint = AccentBlue, modifier = Modifier.size(32.dp))
                                        }
                                    }
                                    Spacer(Modifier.height(6.dp))
                                    Text(
                                        app.label,
                                        color = TextPrimary,
                                        fontSize = 12.sp,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                        textAlign = TextAlign.Center,
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }

        // 6. System Tools Folder Modal (includes Stock AOSP Launcher Fallback!)
        if (showToolsFolder) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(Color(0x99000000))
                    .clickable { showToolsFolder = false },
                contentAlignment = Alignment.Center,
            ) {
                Surface(
                    color = SurfaceDark,
                    shape = RoundedCornerShape(14.dp),
                    border = BorderStroke(1.dp, BorderDark),
                    modifier = Modifier.width(380.dp).clickable(enabled = false) {},
                ) {
                    Column(modifier = Modifier.padding(20.dp), verticalArrangement = Arrangement.spacedBy(14.dp)) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text("System Tools", color = TextPrimary, fontSize = 16.sp, fontWeight = FontWeight.SemiBold)
                            IconButton(onClick = { showToolsFolder = false }, modifier = Modifier.size(32.dp)) {
                                Icon(Icons.Rounded.Close, contentDescription = "Close", tint = TextMuted)
                            }
                        }
                        Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceEvenly) {
                            HomeTile("Settings", Icons.Rounded.Settings, Color(0xFF64748B)) {
                                runCatching { ctx.startActivity(Intent(Settings.ACTION_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }
                            }
                            HomeTile("Files", Icons.Rounded.Folder, Color(0xFFB45309)) {
                                launchFirstMatching(listOf("documentsui", "files"))
                            }
                            HomeTile("Launcher", Icons.Rounded.Home, AccentBlue) {
                                runCatching { ctx.startActivity(Intent(Settings.ACTION_HOME_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun HomeTile(label: String, icon: ImageVector, tileBg: Color, onClick: () -> Unit) {
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        modifier = Modifier
            .clip(RoundedCornerShape(14.dp))
            .clickable { onClick() }
            .padding(6.dp),
    ) {
        Box(
            modifier = Modifier
                .size(62.dp)
                .clip(RoundedCornerShape(16.dp))
                .background(tileBg),
            contentAlignment = Alignment.Center,
        ) {
            Icon(icon, contentDescription = label, tint = Color.White, modifier = Modifier.size(30.dp))
        }
        Spacer(Modifier.height(8.dp))
        Text(label, color = TextPrimary, fontSize = 13.sp, fontWeight = FontWeight.Medium)
    }
}

@Composable
private fun DockIcon(icon: ImageVector, label: String, bg: Color, onClick: () -> Unit) {
    Box(
        modifier = Modifier
            .size(46.dp)
            .clip(RoundedCornerShape(12.dp))
            .background(bg)
            .clickable { onClick() },
        contentAlignment = Alignment.Center,
    ) {
        Icon(icon, contentDescription = label, tint = Color.White, modifier = Modifier.size(24.dp))
    }
}
