package dev.aetherdroid.homenext

import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.Canvas as AndroidCanvas
import android.graphics.drawable.AdaptiveIconDrawable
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
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.ExperimentalFoundationApi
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
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.aetherdroid.homenext.model.*
import dev.aetherdroid.homenext.shortcuts.AppShortcutProvider
import dev.aetherdroid.homenext.state.WorkspaceRepository
import dev.aetherdroid.homenext.widgets.WidgetHostController
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

private val CanvasDark = Color(0xFF101319)
private val SurfaceElevated = Color(0xFF1B202A)
private val ScrimDrawer = Color(0xEB101319) // 92% scrim fixing v0.6.0 ghost bleed-through!
private val AdaptiveDarkPlate = Color(0xFF202632) // Soft dark icon backing eliminating harsh #FFF polka dots
private val PillSearchBg = Color(0xFF1F2631)
private val AccentBlue = Color(0xFF1D7BE0) // Consistent white-on-blue contrast!
private val BorderSubtle = Color(0x1FFFFFFF)
private val TextPrimary = Color(0xFFF3F5F8)
private val TextMuted = Color(0xFF9AA5B4)

class MainActivity : ComponentActivity() {
    private lateinit var widgetHost: WidgetHostController

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        widgetHost = WidgetHostController(this)
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(android.graphics.Color.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.dark(android.graphics.Color.TRANSPARENT),
        )
        setContent {
            MaterialTheme(
                colorScheme = darkColorScheme(
                    background = CanvasDark,
                    surface = SurfaceElevated,
                    primary = AccentBlue,
                    onPrimary = Color.White,
                    onBackground = TextPrimary,
                    onSurface = TextPrimary,
                )
            ) {
                AetherHomeNextScreen()
            }
        }
    }

    override fun onStart() {
        super.onStart()
        widgetHost.startListening()
    }

    override fun onStop() {
        widgetHost.stopListening()
        super.onStop()
    }
}

private fun renderAdaptiveIcon(
    drawable: Drawable,
    normalizeDarkPlate: Boolean,
    sizePx: Int = 128,
): ImageBitmap? = runCatching {
    if (drawable is AdaptiveIconDrawable && normalizeDarkPlate) {
        val bmp = Bitmap.createBitmap(sizePx, sizePx, Bitmap.Config.ARGB_8888)
        val canvas = AndroidCanvas(bmp)
        canvas.drawColor(android.graphics.Color.rgb(32, 38, 50))
        val fg = drawable.foreground
        if (fg != null) {
            val inset = (sizePx * 0.12f).toInt()
            fg.setBounds(-inset, -inset, sizePx + inset, sizePx + inset)
            fg.draw(canvas)
        } else {
            drawable.setBounds(0, 0, sizePx, sizePx)
            drawable.draw(canvas)
        }
        return bmp.asImageBitmap()
    }
    if (drawable is BitmapDrawable && drawable.bitmap != null) {
        return drawable.bitmap.asImageBitmap()
    }
    val bmp = Bitmap.createBitmap(sizePx, sizePx, Bitmap.Config.ARGB_8888)
    val canvas = AndroidCanvas(bmp)
    drawable.setBounds(0, 0, sizePx, sizePx)
    drawable.draw(canvas)
    bmp.asImageBitmap()
}.getOrNull()

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun AetherHomeNextScreen() {
    val ctx = LocalContext.current
    val pm = ctx.packageManager
    var iconPolicy by remember { mutableStateOf(AdaptiveIconPolicy()) }
    var gridPreset by remember { mutableStateOf(GridPreset.Tablet6x4) }
    var showDrawer by remember { mutableStateOf(false) }
    var showSettings by remember { mutableStateOf(false) }
    var activeFolder by remember { mutableStateOf<WorkspaceItem.FolderTile?>(null) }
    var contextApp by remember { mutableStateOf<AppEntry?>(null) }
    var searchQuery by remember { mutableStateOf("") }

    var loaded by remember { mutableStateOf<List<Pair<AppEntry, ImageBitmap?>>>(emptyList()) }
    LaunchedEffect(iconPolicy.darkBackdropNormalization) {
        loaded = withContext(Dispatchers.IO) {
            val intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
            pm.queryIntentActivities(intent, 0)
                .filter { it.activityInfo.packageName != ctx.packageName }
                .distinctBy { it.activityInfo.packageName }
                .map { ri ->
                    val pkg = ri.activityInfo.packageName
                    val info = ri.activityInfo.applicationInfo
                    val isSys = (info.flags and ApplicationInfo.FLAG_SYSTEM) != 0
                    val isGame = Build.VERSION.SDK_INT >= 26 && info.category == ApplicationInfo.CATEGORY_GAME
                    val entry = AppEntry(
                        packageName = pkg,
                        rawLabel = ri.loadLabel(pm)?.toString().orEmpty(),
                        componentName = ri.activityInfo.name.orEmpty(),
                        isGame = isGame,
                        isSystem = isSys,
                    )
                    entry to renderAdaptiveIcon(ri.loadIcon(pm), iconPolicy.darkBackdropNormalization)
                }
        }
    }
    val appEntries = remember(loaded) { loaded.map { it.first } }
    val appByPkg = remember(appEntries) { appEntries.associateBy { it.packageName } }
    val iconMap = remember(loaded) { loaded.associate { it.first.packageName to it.second } }
    val repo = remember(appEntries) {
        WorkspaceRepository(
            initialItems = appEntries.map { WorkspaceItem.AppTile("app_${it.packageName}", it.packageName) },
            initialDock = appEntries.take(4).map { it.packageName },
        )
    }
    var workspaceItems by remember(repo) { mutableStateOf(repo.items) }

    var nowMs by remember { mutableStateOf(System.currentTimeMillis()) }
    LaunchedEffect(Unit) {
        while (true) {
            nowMs = System.currentTimeMillis()
            delay(15_000L)
        }
    }
    val timeStr = remember(nowMs) { SimpleDateFormat("HH:mm", Locale.getDefault()).format(Date(nowMs)) }
    val dateStr = remember(nowMs) { SimpleDateFormat("EEE, d MMMM", Locale.getDefault()).format(Date(nowMs)) }

    fun launch(pkg: String) {
        pm.getLaunchIntentForPackage(pkg)?.let {
            it.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            ctx.startActivity(it)
            showDrawer = false
            activeFolder = null
        }
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(
                Brush.verticalGradient(
                    colors = listOf(Color(0xFF111622), Color(0xFF182234), Color(0xFF0E121A))
                )
            )
    ) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .statusBarsPadding()
                .navigationBarsPadding()
                .padding(horizontal = 32.dp, vertical = 18.dp),
            verticalArrangement = Arrangement.SpaceBetween,
        ) {
            // Top Glance Row
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.Top,
            ) {
                Column {
                    Text(timeStr, color = TextPrimary, fontSize = 36.sp, fontWeight = FontWeight.Light)
                    Text(dateStr, color = TextMuted, fontSize = 13.sp)
                }
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Surface(
                        color = PillSearchBg,
                        shape = RoundedCornerShape(20.dp),
                        border = BorderStroke(1.dp, BorderSubtle),
                        modifier = Modifier.clickable { showDrawer = true },
                    ) {
                        Row(
                            modifier = Modifier.padding(horizontal = 14.dp, vertical = 8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            Icon(Icons.Rounded.Search, contentDescription = "Search", tint = TextMuted, modifier = Modifier.size(16.dp))
                            Text("Search apps", color = TextMuted, fontSize = 12.5.sp)
                        }
                    }
                    Surface(
                        color = PillSearchBg,
                        shape = RoundedCornerShape(20.dp),
                        border = BorderStroke(1.dp, BorderSubtle),
                        modifier = Modifier.clickable { showSettings = true },
                    ) {
                        Box(modifier = Modifier.padding(8.dp)) {
                            Icon(Icons.Rounded.Tune, contentDescription = "Home settings", tint = TextPrimary, modifier = Modifier.size(18.dp))
                        }
                    }
                }
            }

            // Main Adaptive Tablet Grid driven by WorkspaceRepository items (Apps, Folders, Widgets)
            LazyVerticalGrid(
                columns = GridCells.Fixed(gridPreset.cols),
                verticalArrangement = Arrangement.spacedBy(18.dp),
                horizontalArrangement = Arrangement.spacedBy(14.dp),
                modifier = Modifier.weight(1f).padding(vertical = 18.dp),
            ) {
                items(workspaceItems, key = { it.id }) { item ->
                    when (item) {
                        is WorkspaceItem.AppTile -> {
                            val app = appByPkg[item.packageName]
                            if (app != null) {
                                Column(
                                    horizontalAlignment = Alignment.CenterHorizontally,
                                    modifier = Modifier.combinedClickable(
                                        onClick = { launch(app.packageName) },
                                        onLongClick = { contextApp = app },
                                    ),
                                ) {
                                    val shape = RoundedCornerShape((52f * iconPolicy.shape.cornerFraction).dp)
                                    Box(
                                        modifier = Modifier
                                            .size(52.dp)
                                            .clip(shape)
                                            .background(AdaptiveDarkPlate),
                                        contentAlignment = Alignment.Center,
                                    ) {
                                        val bmp = iconMap[app.packageName]
                                        if (bmp != null) {
                                            Image(bitmap = bmp, contentDescription = app.displayLabel, modifier = Modifier.fillMaxSize())
                                        } else {
                                            Icon(Icons.Rounded.Apps, contentDescription = app.displayLabel, tint = TextPrimary)
                                        }
                                    }
                                    Spacer(modifier = Modifier.height(6.dp))
                                    Text(
                                        text = app.displayLabel,
                                        color = TextPrimary,
                                        fontSize = 11.5.sp,
                                        lineHeight = 14.sp,
                                        maxLines = 2,
                                        overflow = TextOverflow.Ellipsis,
                                        textAlign = TextAlign.Center,
                                    )
                                }
                            }
                        }
                        is WorkspaceItem.FolderTile -> {
                            Column(
                                horizontalAlignment = Alignment.CenterHorizontally,
                                modifier = Modifier.clickable { activeFolder = item },
                            ) {
                                Box(
                                    modifier = Modifier
                                        .size(52.dp)
                                        .clip(RoundedCornerShape(16.dp))
                                        .background(Color(0xFF232B3A)),
                                    contentAlignment = Alignment.Center,
                                ) {
                                    Icon(Icons.Rounded.Folder, contentDescription = item.title, tint = AccentBlue)
                                }
                                Spacer(modifier = Modifier.height(6.dp))
                                Text(
                                    text = item.title,
                                    color = TextPrimary,
                                    fontSize = 11.5.sp,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                    textAlign = TextAlign.Center,
                                )
                            }
                        }
                        is WorkspaceItem.WidgetTile -> {
                            Surface(
                                color = SurfaceElevated,
                                shape = RoundedCornerShape(14.dp),
                                border = BorderStroke(1.dp, BorderSubtle),
                            ) {
                                Box(
                                    modifier = Modifier.padding(10.dp),
                                    contentAlignment = Alignment.Center,
                                ) {
                                    Text(item.label, color = TextMuted, fontSize = 11.sp, maxLines = 1)
                                }
                            }
                        }
                    }
                }
            }

            // Floating Frosted Tablet Dock
            Box(modifier = Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
                Surface(
                    color = Color(0xCC161B24),
                    shape = RoundedCornerShape(22.dp),
                    border = BorderStroke(1.dp, BorderSubtle),
                ) {
                    Row(
                        modifier = Modifier.padding(horizontal = 14.dp, vertical = 9.dp),
                        horizontalArrangement = Arrangement.spacedBy(14.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        repo.dockPackages.mapNotNull { pkg -> appEntries.find { it.packageName == pkg } }.forEach { app ->
                            Box(
                                modifier = Modifier
                                    .size(44.dp)
                                    .clip(RoundedCornerShape(12.dp))
                                    .background(AdaptiveDarkPlate)
                                    .clickable { launch(app.packageName) },
                                contentAlignment = Alignment.Center,
                            ) {
                                val bmp = iconMap[app.packageName]
                                if (bmp != null) {
                                    Image(bitmap = bmp, contentDescription = app.displayLabel, modifier = Modifier.fillMaxSize())
                                }
                            }
                        }
                        Box(
                            modifier = Modifier
                                .size(44.dp)
                                .clip(RoundedCornerShape(12.dp))
                                .background(Color(0x28FFFFFF))
                                .clickable { showDrawer = true },
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(Icons.Rounded.Apps, contentDescription = "All apps", tint = TextPrimary)
                        }
                    }
                }
            }
        }

        // High-Calm 92% Opacity App Drawer (Zero Ghost Bleed-Through, Pill Search, 2-Line Labels)
        if (showDrawer) {
            val filtered = remember(appEntries, searchQuery) {
                WorkspaceRepository.searchApps(appEntries, searchQuery)
            }
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(ScrimDrawer)
                    .statusBarsPadding()
                    .navigationBarsPadding()
                    .padding(horizontal = 28.dp, vertical = 20.dp),
            ) {
                Column(verticalArrangement = Arrangement.spacedBy(16.dp)) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text("All Apps", color = TextPrimary, fontSize = 20.sp, fontWeight = FontWeight.SemiBold)
                        IconButton(onClick = { showDrawer = false }) {
                            Icon(Icons.Rounded.Close, contentDescription = "Close", tint = TextPrimary)
                        }
                    }
                    OutlinedTextField(
                        value = searchQuery,
                        onValueChange = { searchQuery = it },
                        placeholder = { Text("Search apps and games…", color = TextMuted) },
                        leadingIcon = { Icon(Icons.Rounded.Search, contentDescription = null, tint = TextMuted) },
                        singleLine = true,
                        shape = RoundedCornerShape(24.dp),
                        colors = OutlinedTextFieldDefaults.colors(
                            focusedContainerColor = PillSearchBg,
                            unfocusedContainerColor = PillSearchBg,
                            focusedBorderColor = AccentBlue,
                            unfocusedBorderColor = BorderSubtle,
                        ),
                        modifier = Modifier.fillMaxWidth(),
                    )
                    LazyVerticalGrid(
                        columns = GridCells.Adaptive(minSize = 104.dp),
                        verticalArrangement = Arrangement.spacedBy(16.dp),
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        items(filtered, key = { it.packageName }) { app ->
                            Column(
                                horizontalAlignment = Alignment.CenterHorizontally,
                                modifier = Modifier.clickable { launch(app.packageName) },
                            ) {
                                Box(
                                    modifier = Modifier
                                        .size(50.dp)
                                        .clip(RoundedCornerShape(14.dp))
                                        .background(AdaptiveDarkPlate),
                                ) {
                                    iconMap[app.packageName]?.let {
                                        Image(bitmap = it, contentDescription = app.displayLabel, modifier = Modifier.fillMaxSize())
                                    }
                                }
                                Spacer(modifier = Modifier.height(6.dp))
                                Text(
                                    app.displayLabel,
                                    color = TextPrimary,
                                    fontSize = 11.5.sp,
                                    maxLines = 2,
                                    overflow = TextOverflow.Ellipsis,
                                    textAlign = TextAlign.Center,
                                )
                            }
                        }
                    }
                }
            }
        }

        // Folder Modal Sheet
        activeFolder?.let { folder ->
            AlertDialog(
                onDismissRequest = { activeFolder = null },
                containerColor = SurfaceElevated,
                title = { Text(folder.title, color = TextPrimary) },
                text = {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        folder.packages.mapNotNull { appByPkg[it] }.forEach { app ->
                            TextButton(onClick = { launch(app.packageName) }) {
                                Text(app.displayLabel, color = TextPrimary)
                            }
                        }
                    }
                },
                confirmButton = {
                    TextButton(onClick = { activeFolder = null }) { Text("Close", color = TextMuted) }
                },
            )
        }

        // Long-Press App Context Sheet with Deep LauncherApps Shortcuts
        contextApp?.let { app ->
            val shortcuts = remember(app.packageName) {
                AppShortcutProvider.queryShortcuts(ctx, app.packageName)
            }
            AlertDialog(
                onDismissRequest = { contextApp = null },
                containerColor = SurfaceElevated,
                title = { Text(app.displayLabel, color = TextPrimary) },
                text = {
                    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        shortcuts.forEach { sc ->
                            TextButton(onClick = {
                                AppShortcutProvider.launchShortcut(ctx, sc)
                                contextApp = null
                            }) {
                                Text(sc.shortLabel, color = AccentBlue)
                            }
                        }
                        TextButton(onClick = {
                            runCatching {
                                ctx.startActivity(
                                    Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:${app.packageName}"))
                                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                                )
                            }
                            contextApp = null
                        }) { Text("App info", color = TextPrimary) }
                        if (!app.isSystem) {
                            TextButton(onClick = {
                                runCatching {
                                    ctx.startActivity(
                                        Intent(Intent.ACTION_DELETE, Uri.parse("package:${app.packageName}"))
                                            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                                    )
                                }
                                contextApp = null
                            }) { Text("Uninstall", color = Color(0xFFF87171)) }
                        }
                    }
                },
                confirmButton = {
                    TextButton(onClick = { contextApp = null }) { Text("Close", color = TextMuted) }
                },
            )
        }

        // Home Settings Dialog (Switch Launcher lives ONLY here, never inside folders!)
        if (showSettings) {
            AlertDialog(
                onDismissRequest = { showSettings = false },
                containerColor = SurfaceElevated,
                title = { Text("Home settings", color = TextPrimary) },
                text = {
                    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                        Text("Grid density", color = TextMuted, fontSize = 12.sp)
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            GridPreset.entries.forEach { preset ->
                                val active = preset == gridPreset
                                Button(
                                    onClick = { gridPreset = preset },
                                    colors = ButtonDefaults.buttonColors(
                                        containerColor = if (active) AccentBlue else PillSearchBg,
                                        contentColor = Color.White,
                                    ),
                                    contentPadding = PaddingValues(horizontal = 10.dp, vertical = 6.dp),
                                ) {
                                    Text(preset.label, fontSize = 12.sp)
                                }
                            }
                        }
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text("Dark adaptive icon plates", color = TextPrimary, fontSize = 13.sp)
                            Switch(
                                checked = iconPolicy.darkBackdropNormalization,
                                onCheckedChange = {
                                    iconPolicy = iconPolicy.copy(darkBackdropNormalization = it)
                                },
                            )
                        }
                        TextButton(onClick = {
                            runCatching {
                                ctx.startActivity(
                                    Intent(Settings.ACTION_HOME_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                                )
                            }
                        }) {
                            Text("Switch default launcher (AOSP Launcher3 fallback)", color = AccentBlue)
                        }
                    }
                },
                confirmButton = {
                    Button(
                        onClick = { showSettings = false },
                        colors = ButtonDefaults.buttonColors(containerColor = AccentBlue, contentColor = Color.White),
                    ) { Text("Done") }
                },
            )
        }
    }
}
