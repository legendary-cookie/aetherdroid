package dev.aetherdroid.link

import android.graphics.Bitmap
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val initHost = intent.getStringExtra("host") ?: "http://127.0.0.1:47290"
        val initCode = intent.getStringExtra("pair_code") ?: ""
        val initToken = intent.getStringExtra("token") ?: ""
        val autoStream = intent.getBooleanExtra("auto_stream", false)
        setContent {
            MaterialTheme(
                colorScheme = darkColorScheme(
                    primary = Color(0xFF0EA5E9),
                    background = Color(0xFF0C0E12),
                    surface = Color(0xFF13161D),
                    onPrimary = Color(0xFF03131D),
                ),
            ) {
                AetherLinkApp(initHost, initCode, initToken, autoStream)
            }
        }
    }
}

@Composable
fun AetherLinkApp(
    initHost: String,
    initCode: String,
    initToken: String,
    autoStream: Boolean,
) {
    var hostUrl by remember { mutableStateOf(initHost) }
    var token by remember { mutableStateOf(initToken) }
    var pairingCode by remember { mutableStateOf(initCode) }
    var statusMsg by remember { mutableStateOf("Ready — pair with 6-digit code or connect to host") }
    var tab by remember { mutableStateOf(0) } // 0 = Instances, 1 = Desktop, 2 = Pair/Hosts
    var instances by remember { mutableStateOf<List<RemoteInstance>>(emptyList()) }
    var activeInstance by remember { mutableStateOf<RemoteInstance?>(null) }
    var liveFrame by remember { mutableStateOf<Bitmap?>(null) }
    var desktopFrame by remember { mutableStateOf<Bitmap?>(null) }
    var frameLatencyMs by remember { mutableStateOf(0L) }
    var showGamepad by remember { mutableStateOf(true) }
    val scope = rememberCoroutineScope()

    val client = remember(hostUrl, token) { AetherLinkClient(hostUrl.trimEnd('/'), token.trim()) }

    // Auto-pair or auto-connect when launched with intent extras (or saved token)
    LaunchedEffect(Unit) {
        if (pairingCode.length == 6 && token.isBlank()) {
            runCatching { client.completePairing(pairingCode, Build.MODEL) }
                .onSuccess {
                    token = it.sessionToken
                    statusMsg = "Paired (${it.role}) · ${it.deviceId.take(8)}"
                }
                .onFailure { statusMsg = "Pair failed: ${it.message}" }
        }
    }

    LaunchedEffect(token) {
        if (token.isNotBlank()) {
            val c = AetherLinkClient(hostUrl.trimEnd('/'), token.trim())
            runCatching { c.listInstances() }.onSuccess { list ->
                instances = list
                statusMsg = "Connected · ${list.size} instance(s)"
                if (autoStream && activeInstance == null) {
                    activeInstance = list.firstOrNull { it.state == "running" || it.state == "afk_headless" }
                        ?: list.firstOrNull()
                }
            }
        }
    }

    // Live Android Instance streaming loop
    LaunchedEffect(activeInstance?.id, token) {
        val inst = activeInstance ?: return@LaunchedEffect
        val c = AetherLinkClient(hostUrl.trimEnd('/'), token.trim())
        while (activeInstance?.id == inst.id) {
            val t0 = System.currentTimeMillis()
            val bmp = runCatching { c.fetchFrame(inst.id) }.getOrNull()
            if (bmp != null) {
                liveFrame = bmp
                frameLatencyMs = System.currentTimeMillis() - t0
            }
            delay(80)
        }
    }

    // Full Windows Desktop Mode streaming loop (when tab == 1); clears stale frame on revocation (fixes M7)
    LaunchedEffect(tab, token) {
        if (tab != 1 || token.isBlank()) {
            desktopFrame = null
            return@LaunchedEffect
        }
        val c = AetherLinkClient(hostUrl.trimEnd('/'), token.trim())
        while (tab == 1) {
            desktopFrame = runCatching { c.fetchDesktopFrame() }.getOrNull()
            delay(500)
        }
    }

    Surface(modifier = Modifier.fillMaxSize(), color = Color(0xFF0C0E12)) {
        if (activeInstance != null) {
            val inst = activeInstance!!
            var dragStart by remember { mutableStateOf<Offset?>(null) }
            var dragEnd by remember { mutableStateOf<Offset?>(null) }

            Column(modifier = Modifier.fillMaxSize()) {
                // Top Remote Control Bar
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(Color(0xFF13161D))
                        .padding(horizontal = 12.dp, vertical = 8.dp),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column {
                        Text(inst.name, color = Color.White, fontWeight = FontWeight.Bold, fontSize = 15.sp)
                        Text(
                            "LIVE · ${frameLatencyMs}ms · ${inst.width}×${inst.height} · ${inst.mode}",
                            color = Color(0xFF22C55E),
                            fontFamily = FontFamily.Monospace,
                            fontSize = 11.sp,
                        )
                    }
                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        OutlinedButton(onClick = { showGamepad = !showGamepad }, contentPadding = PaddingValues(horizontal = 10.dp, vertical = 4.dp)) {
                            Text(if (showGamepad) "Hide Pad" else "Gamepad", fontSize = 12.sp)
                        }
                        Button(onClick = { activeInstance = null; liveFrame = null }, contentPadding = PaddingValues(horizontal = 12.dp, vertical = 4.dp)) {
                            Text("Exit", fontSize = 12.sp)
                        }
                    }
                }

                // Live Interactive Stream Canvas + Stardesk-Style Floating Gamepad Overlay
                Box(
                    modifier = Modifier
                        .weight(1f)
                        .fillMaxWidth()
                        .background(Color.Black)
                        .pointerInput(inst.id) {
                            detectTapGestures { offset ->
                                val x = (offset.x / size.width * inst.width).toInt()
                                val y = (offset.y / size.height * inst.height).toInt()
                                scope.launch { runCatching { client.sendTap(inst.id, x, y) } }
                            }
                        }
                        .pointerInput(inst.id) {
                            detectDragGestures(
                                onDragStart = { dragStart = it; dragEnd = it },
                                onDrag = { change, _ -> dragEnd = change.position },
                                onDragEnd = {
                                    val s = dragStart
                                    val e = dragEnd
                                    if (s != null && e != null) {
                                        val x1 = (s.x / size.width * inst.width).toInt()
                                        val y1 = (s.y / size.height * inst.height).toInt()
                                        val x2 = (e.x / size.width * inst.width).toInt()
                                        val y2 = (e.y / size.height * inst.height).toInt()
                                        scope.launch { runCatching { client.sendSwipe(inst.id, x1, y1, x2, y2) } }
                                    }
                                    dragStart = null
                                    dragEnd = null
                                },
                            )
                        },
                    contentAlignment = Alignment.Center,
                ) {
                    val bmp = liveFrame
                    if (bmp != null) {
                        Image(
                            bitmap = bmp.asImageBitmap(),
                            contentDescription = "Live Android Stream",
                            modifier = Modifier.fillMaxSize(),
                            contentScale = ContentScale.Fit,
                        )
                    } else {
                        Text("Streaming ${inst.name}…", color = Color(0xFF94A3B8))
                    }

                    if (showGamepad) {
                        // Left Virtual D-Pad
                        Box(
                            modifier = Modifier
                                .align(Alignment.BottomStart)
                                .padding(18.dp)
                                .size(92.dp)
                                .clip(CircleShape)
                                .background(Color(0x550EA5E9)),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text("D-PAD", color = Color.White, fontWeight = FontWeight.Bold, fontSize = 11.sp)
                        }

                        // Right Action Buttons (A/B)
                        Row(
                            modifier = Modifier.align(Alignment.BottomEnd).padding(18.dp),
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                        ) {
                            SmallFloatingActionButton(
                                onClick = { scope.launch { runCatching { client.sendTap(inst.id, (inst.width * 0.78).toInt(), (inst.height * 0.78).toInt()) } } },
                                containerColor = Color(0x880EA5E9),
                                contentColor = Color.White,
                            ) { Text("A", fontWeight = FontWeight.Bold) }
                            SmallFloatingActionButton(
                                onClick = { scope.launch { runCatching { client.sendTap(inst.id, (inst.width * 0.88).toInt(), (inst.height * 0.68).toInt()) } } },
                                containerColor = Color(0x8822C55E),
                                contentColor = Color.White,
                            ) { Text("B", fontWeight = FontWeight.Bold) }
                        }
                    }
                }

                // Bottom Android Nav Rail
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(Color(0xFF13161D))
                        .padding(vertical = 6.dp),
                    horizontalArrangement = Arrangement.SpaceEvenly,
                ) {
                    TextButton(onClick = { scope.launch { runCatching { client.sendKey(inst.id, 4) } } }) { Text("◀ Back") }
                    TextButton(onClick = { scope.launch { runCatching { client.sendKey(inst.id, 3) } } }) { Text("● Home") }
                    TextButton(onClick = { scope.launch { runCatching { client.sendKey(inst.id, 187) } } }) { Text("■ Recents") }
                }
            }
        } else {
            Scaffold(
                containerColor = Color(0xFF0C0E12),
                bottomBar = {
                    NavigationBar(containerColor = Color(0xFF13161D)) {
                        NavigationBarItem(selected = tab == 0, onClick = { tab = 0 }, icon = { Text("📱") }, label = { Text("Devices") })
                        NavigationBarItem(selected = tab == 1, onClick = { tab = 1 }, icon = { Text("🖥") }, label = { Text("Desktop") })
                        NavigationBarItem(selected = tab == 2, onClick = { tab = 2 }, icon = { Text("🔗") }, label = { Text("Pair & Host") })
                    }
                },
            ) { pad ->
                Column(
                    modifier = Modifier.fillMaxSize().padding(pad).padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column {
                            Text("AetherLink", color = Color.White, fontWeight = FontWeight.Bold, fontSize = 20.sp)
                            Text(statusMsg, color = Color(0xFF94A3B8), fontSize = 12.sp)
                        }
                        Button(onClick = {
                            scope.launch {
                                runCatching { client.listInstances() }
                                    .onSuccess { instances = it; statusMsg = "Connected · ${it.size} device(s)" }
                                    .onFailure { statusMsg = "Refresh failed: ${it.message}" }
                            }
                        }) { Text("Sync") }
                    }

                    if (tab == 0) {
                        if (instances.isEmpty()) {
                            Card(
                                colors = CardDefaults.cardColors(containerColor = Color(0xFF13161D)),
                                border = BorderStroke(1.dp, Color(0xFF252C3B)),
                                modifier = Modifier.fillMaxWidth(),
                            ) {
                                Column(Modifier.padding(18.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                                    Text("No Android Instances Connected", color = Color.White, fontWeight = FontWeight.SemiBold)
                                    Text("Go to Pair & Host to enter a 6-digit pairing code from AetherDroid Desktop.", color = Color(0xFF94A3B8), fontSize = 12.sp)
                                    Button(onClick = { tab = 2 }) { Text("Pair with Host") }
                                }
                            }
                        } else {
                            LazyColumn(verticalArrangement = Arrangement.spacedBy(10.dp), modifier = Modifier.weight(1f)) {
                                items(instances) { inst ->
                                    val online = inst.state == "running" || inst.state == "afk_headless"
                                    Card(
                                        colors = CardDefaults.cardColors(containerColor = Color(0xFF13161D)),
                                        border = BorderStroke(1.dp, if (online) Color(0xFF22C55E) else Color(0xFF252C3B)),
                                        shape = RoundedCornerShape(10.dp),
                                        modifier = Modifier.fillMaxWidth(),
                                    ) {
                                        Column(Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                                            Row(
                                                modifier = Modifier.fillMaxWidth(),
                                                horizontalArrangement = Arrangement.SpaceBetween,
                                            ) {
                                                Text(inst.name, color = Color.White, fontWeight = FontWeight.Bold, fontSize = 15.sp)
                                                Text(
                                                    if (online) "ONLINE" else "OFFLINE",
                                                    color = if (online) Color(0xFF22C55E) else Color(0xFF94A3B8),
                                                    fontFamily = FontFamily.Monospace,
                                                    fontSize = 11.sp,
                                                    fontWeight = FontWeight.Bold,
                                                )
                                            }
                                            Text(
                                                "${inst.mode} · ${inst.vcpus}C / ${inst.ramMb}MB · RSS ${inst.ramRssMb.toInt()}MB",
                                                color = Color(0xFF94A3B8),
                                                fontFamily = FontFamily.Monospace,
                                                fontSize = 11.5.sp,
                                            )
                                            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                                Button(
                                                    onClick = { activeInstance = inst },
                                                    enabled = online,
                                                    modifier = Modifier.weight(1f),
                                                ) { Text("Live Stream") }
                                                OutlinedButton(
                                                    onClick = {
                                                        scope.launch {
                                                            runCatching { client.controlInstance(inst.id, if (online) "stop" else "start") }
                                                            delay(800)
                                                            runCatching { client.listInstances() }.onSuccess { instances = it }
                                                        }
                                                    },
                                                ) { Text(if (online) "Stop" else "Start") }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    } else if (tab == 1) {
                        Card(
                            colors = CardDefaults.cardColors(containerColor = Color(0xFF13161D)),
                            border = BorderStroke(1.dp, Color(0xFF252C3B)),
                            modifier = Modifier.fillMaxWidth().weight(1f),
                        ) {
                            Box(Modifier.fillMaxSize().background(Color.Black), contentAlignment = Alignment.Center) {
                                val bmp = desktopFrame
                                if (bmp != null) {
                                    Image(
                                        bitmap = bmp.asImageBitmap(),
                                        contentDescription = "Windows Remote Desktop",
                                        modifier = Modifier.fillMaxSize(),
                                        contentScale = ContentScale.Fit,
                                    )
                                } else {
                                    Text(
                                        "Full Windows Desktop Mode is disabled by default.\nAuthorize it in AetherDroid Desktop → AetherLink.",
                                        color = Color(0xFF94A3B8),
                                        fontSize = 12.5.sp,
                                    )
                                }
                            }
                        }
                    } else {
                        OutlinedTextField(
                            value = hostUrl,
                            onValueChange = {
                                if (it != hostUrl) {
                                    hostUrl = it
                                    // Clear credentials & cached frames when switching hosts (fixes H4)
                                    token = ""
                                    instances = emptyList()
                                    activeInstance = null
                                    liveFrame = null
                                    desktopFrame = null
                                }
                            },
                            label = { Text("AetherDroid Host URL") },
                            modifier = Modifier.fillMaxWidth(),
                        )
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                            OutlinedTextField(
                                value = pairingCode,
                                onValueChange = { pairingCode = it },
                                label = { Text("6-Digit Pair Code") },
                                modifier = Modifier.weight(1f),
                            )
                            Button(onClick = {
                                scope.launch {
                                    runCatching { client.completePairing(pairingCode.trim(), Build.MODEL) }
                                        .onSuccess {
                                            token = it.sessionToken
                                            statusMsg = "Paired (${it.role}) · ${it.deviceId.take(8)}"
                                            tab = 0
                                        }
                                        .onFailure { statusMsg = "Pair failed: ${it.message}" }
                                }
                            }) { Text("Pair") }
                        }
                        OutlinedTextField(
                            value = token,
                            onValueChange = { token = it },
                            label = { Text("Session Token (auto-filled after pairing)") },
                            modifier = Modifier.fillMaxWidth(),
                        )
                    }
                }
            }
        }
    }
}
