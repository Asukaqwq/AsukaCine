package xyz.linplayer.app.ui.pages

import android.graphics.BitmapFactory
import android.os.SystemClock
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.VectorConverter
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.detectDragGesturesAfterLongPress
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsTopHeight
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.zIndex
import androidx.navigation.NavBackStackEntry
import androidx.navigation.NavController
import androidx.navigation.toRoute
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlin.math.roundToInt
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import xyz.linplayer.app.data.bool
import xyz.linplayer.app.data.Account
import xyz.linplayer.app.data.LocalApp
import xyz.linplayer.app.data.ToastKind
import xyz.linplayer.app.data.arr
import xyz.linplayer.app.data.dbl
import xyz.linplayer.app.data.long
import xyz.linplayer.app.data.obj
import xyz.linplayer.app.data.str
import xyz.linplayer.app.ui.Route
import xyz.linplayer.app.ui.components.LocalTabClearance
import xyz.linplayer.app.ui.components.LongShotTarget
import xyz.linplayer.app.ui.components.BtnKind
import xyz.linplayer.app.ui.components.Body
import xyz.linplayer.app.ui.components.Dim3
import xyz.linplayer.app.ui.components.EmptyState
import xyz.linplayer.app.ui.components.Hairline
import xyz.linplayer.app.ui.components.LpButton
import xyz.linplayer.app.ui.components.LpDialog
import xyz.linplayer.app.ui.components.LpField
import xyz.linplayer.app.ui.components.LpFloatingMenu
import xyz.linplayer.app.ui.components.LpFloatingMenuDivider
import xyz.linplayer.app.ui.components.LpFloatingMenuItem
import xyz.linplayer.app.ui.components.LpIconButton
import xyz.linplayer.app.ui.components.LpScaffold
import xyz.linplayer.app.ui.components.MenuAnchor
import xyz.linplayer.app.ui.components.Panel
import xyz.linplayer.app.ui.components.pressable
import xyz.linplayer.app.ui.theme.Dim
import xyz.linplayer.app.ui.theme.LpIcons
import xyz.linplayer.app.ui.theme.Lp
import xyz.linplayer.app.ui.theme.LpR as R
import xyz.linplayer.app.ui.theme.Sp
import xyz.linplayer.app.ui.components.Dim2
import xyz.linplayer.app.data.strList
import coil3.compose.AsyncImage
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.clickable
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.compose.rememberLauncherForActivityResult

/**
 * 服务器管理（底栏 Tab 2 · Hills 风格双列卡片网格 + 丰富快捷操作菜单）。
 *
 * - 点按卡片直接切换当前服务器，长按卡片可拖动换位置；点击卡片右下「⋮」（或点按当前卡片）呼出分组操作菜单：
 *   服务器线路 / 修改图标 / 编辑名称备注 / 允许聚合 / 允许调用外部 API / 媒体库统计 / 观看记录 / 播放选项 / 修改密码 / 删除。
 */
@Composable
fun ServersPage(nav: NavController) {
    val app = LocalApp.current
    val c = Lp.colors
    val scope = rememberCoroutineScope()
    val list = rememberLazyListState()
    LongShotTarget(list)

    val haptic = LocalHapticFeedback.current

    var accounts by remember { mutableStateOf<List<Account>>(emptyList()) }
    var status by remember { mutableStateOf<Map<String, String>>(emptyMap()) }
    var apiScopeMode by remember { mutableStateOf("all") }
    var apiAllowedServers by remember { mutableStateOf<Set<String>>(emptySet()) }
    var menuForId by remember { mutableStateOf<String?>(null) }
    var editFor by remember { mutableStateOf<Account?>(null) }
    var iconFor by remember { mutableStateOf<Account?>(null) }
    var statsFor by remember { mutableStateOf<Account?>(null) }
    var confirmDelete by remember { mutableStateOf<Account?>(null) }
    var hostFor by remember { mutableStateOf<Account?>(null) }
    var topMoreOpen by remember { mutableStateOf(false) }
    var draggingId by remember { mutableStateOf<String?>(null) }
    var dragOrder by remember { mutableStateOf<List<String>?>(null) }
    var dragOriginSlot by remember { mutableStateOf(Offset.Zero) }
    var dragOffset by remember { mutableStateOf(Offset.Zero) }
    var lastDragEndMs by remember { mutableLongStateOf(0L) }
    var listViewportTop by remember { mutableFloatStateOf(0f) }
    var listViewportBottom by remember { mutableFloatStateOf(0f) }
    val groupOpen = remember { androidx.compose.runtime.mutableStateMapOf<String, Boolean>() }
    var reload by remember { mutableStateOf(0) }
    var switchingId by remember { mutableStateOf<String?>(null) }

    val primaryAccounts = remember(accounts) { accounts.filter { it.plugin == null } }
    val pluginAccounts = remember(accounts) { accounts.filter { it.plugin != null } }

    fun normSrv(s: String): String = s.trim().trimEnd('/')

    fun movePrimaryServer(fromPrimaryIdx: Int, toPrimaryIdx: Int) {
        if (fromPrimaryIdx !in primaryAccounts.indices || toPrimaryIdx !in primaryAccounts.indices || fromPrimaryIdx == toPrimaryIdx) return
        val fromAcc = primaryAccounts[fromPrimaryIdx]
        val toAcc = primaryAccounts[toPrimaryIdx]
        val realFrom = accounts.indexOfFirst { it.id == fromAcc.id }
        val realTo = accounts.indexOfFirst { it.id == toAcc.id }
        if (realFrom < 0 || realTo < 0 || realFrom == realTo) return
        val prev = accounts
        val next = accounts.toMutableList().apply { add(realTo, removeAt(realFrom)) }
        accounts = next
        scope.launch {
            runCatching {
                app.call("account.reorderAccounts", args("from" to realFrom, "to" to realTo))
            }.onSuccess {
                app.notifyInvalidate("accounts")
            }.onFailure {
                accounts = prev
                app.report(it)
            }
        }
    }

    LaunchedEffect(reload) {
        accounts = Account.list(runCatching { app.call("account.listAccounts") }.getOrNull())
        launch {
            val prefs = runCatching { app.call("prefs.getPrefs") }.getOrNull().obj()
            apiScopeMode = if (prefs.str("api_scope_mode") == "selected") "selected" else "all"
            apiAllowedServers = prefs.strList("api_allowed_servers").map(::normSrv).filter { it.isNotEmpty() }.toSet()
        }
        launch {
            val probed = runCatching { app.call("account.probeAccounts") }.getOrNull().arr()
            status = status + probed.mapNotNull { e ->
                val o = e.obj() ?: return@mapNotNull null
                val id = o.str("server") ?: return@mapNotNull null
                id to if (o.bool("ok")) "ok" else "down"
            }
        }
    }
    LaunchedEffect(Unit) { app.invalidate.collect { if (it == "accounts" || it == "all") reload++ } }

    val switchTo: (Account) -> Unit = { a ->
        if (!a.isActive && switchingId == null) scope.launch {
            val prev = accounts
            switchingId = a.id
            accounts = accounts.map { it.copy(isActive = it.id == a.id) }
            try {
                app.switchServer(a.id)
                    .onSuccess { app.toast("已切到「${a.name}」", ToastKind.Ok) }
                    .onFailure {
                        accounts = prev
                        app.report(it)
                    }
            } finally {
                switchingId = null
            }
        }
    }

    val setAggregate: (Account) -> Unit = { a ->
        scope.launch {
            runCatching { app.call("source.setAggregate", args("server_id" to a.id, "allow" to !a.aggregate)) }
                .onSuccess { reload++ }.onFailure { app.report(it) }
        }
    }

    val toggleApiForServer: (Account) -> Unit = { a ->
        val key = normSrv(a.server)
        val currentlyAllowed = apiScopeMode != "selected" || key in apiAllowedServers
        val mediaServerKeys = accounts
            .filter {
                it.plugin == null && it.kind.orEmpty().lowercase().let { k -> k.isEmpty() || k == "emby" || k == "uhd" }
            }
            .map { normSrv(it.server) }
            .filter { it.isNotEmpty() }
            .toSet()
        val nextAllowed = if (apiScopeMode != "selected") {
            // 原为全开：首次关闭某台（例如电报服）时自动切入白名单并保留其余媒体服
            mediaServerKeys - key
        } else if (currentlyAllowed) {
            apiAllowedServers - key
        } else {
            apiAllowedServers + key
        }
        scope.launch {
            runCatching {
                app.call(
                    "prefs.setPrefs",
                    args(
                        "api_scope_mode" to "selected",
                        "api_allowed_servers" to jsonArrayOf(nextAllowed.toList()),
                    ),
                )
            }.onSuccess {
                apiScopeMode = "selected"
                apiAllowedServers = nextAllowed
                xyz.linplayer.app.ui.components.clearExternalRatingsCache()
                xyz.linplayer.app.data.MetaCache.clearAll()
                app.toast(
                    if (key in nextAllowed) "已允许「${a.name}」调用 TMDB / MDBList API"
                    else "已屏蔽「${a.name}」的外部 API 调用（零请求）",
                    ToastKind.Ok,
                )
            }.onFailure { app.report(it) }
        }
    }

    val renderServerMenu: @Composable ColumnScope.(Account) -> Unit = { a ->
        val isPlugin = a.plugin != null
        val isFileBrowse = !isPlugin && a.kind.orEmpty().lowercase().let { k -> k == "quark" || k == "local" }
        val isMediaSrv = !isPlugin && !isFileBrowse
        val apiEnabled = apiScopeMode != "selected" || normSrv(a.server) in apiAllowedServers
        if (isPlugin) {
            val why = a.plugin.str("unavailable").orEmpty()
            if (!a.isActive && why.isEmpty()) {
                LpFloatingMenuItem(LpIcons.checkCircle, "设为当前数据源") { menuForId = null; switchTo(a) }
            }
            LpFloatingMenuItem(LpIcons.infinity, "允许聚合", if (a.aggregate) "开" else "关") {
                menuForId = null; setAggregate(a)
            }
            LpFloatingMenuItem(LpIcons.line, "修改地址") { menuForId = null; hostFor = a }
            LpFloatingMenuDivider()
            LpFloatingMenuItem(LpIcons.trash, "删除", danger = true) { menuForId = null; confirmDelete = a }
        } else {
            if (!a.isActive) {
                LpFloatingMenuItem(LpIcons.checkCircle, "设为当前服务器") { menuForId = null; switchTo(a) }
            }
            if (isMediaSrv) {
                LpFloatingMenuItem(LpIcons.line, "服务器线路") {
                    menuForId = null
                    nav.navigate(Route.Lines(a.id, a.name))
                }
            }
            LpFloatingMenuItem(LpIcons.image, "修改图标") { menuForId = null; iconFor = a }
            LpFloatingMenuItem(LpIcons.pencil, "修改备注") { menuForId = null; editFor = a }
            if (isMediaSrv) {
                LpFloatingMenuItem(LpIcons.infinity, "允许聚合", if (a.aggregate) "开" else "关") {
                    menuForId = null; setAggregate(a)
                }
                LpFloatingMenuItem(
                    LpIcons.shield,
                    "外部 API",
                    if (apiEnabled) "已允许" else "已屏蔽",
                ) {
                    menuForId = null; toggleApiForServer(a)
                }
                LpFloatingMenuDivider()
                LpFloatingMenuItem(LpIcons.info, "媒体库统计") { menuForId = null; statsFor = a }
                LpFloatingMenuItem(LpIcons.clock, "观看记录") { menuForId = null; nav.navigate(Route.History) }
                LpFloatingMenuItem(LpIcons.sliders, "播放选项") {
                    menuForId = null; nav.navigate(Route.SettingsSub("player"))
                }
                LpFloatingMenuDivider()
                LpFloatingMenuItem(LpIcons.lock, "修改密码") { menuForId = null; editFor = a }
                LpFloatingMenuItem(LpIcons.pencil, "编辑") { menuForId = null; editFor = a }
            }
            LpFloatingMenuDivider()
            LpFloatingMenuItem(LpIcons.trash, "删除", danger = true) { menuForId = null; confirmDelete = a }
        }
    }

    val screenW = LocalConfiguration.current.screenWidthDp
    val hPad = if (screenW >= 840) 24.dp else Sp.x16
    val gridCols = when {
        screenW >= 960 -> 4
        screenW >= 640 -> 3
        else -> 2
    }
    val bottomPad = WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding() +
        LocalTabClearance.current + Sp.x20

    LaunchedEffect(primaryAccounts) {
        val cur = draggingId ?: return@LaunchedEffect
        if (primaryAccounts.none { it.id == cur }) {
            draggingId = null
            dragOrder = null
            dragOffset = Offset.Zero
        }
    }

    Column(Modifier.fillMaxSize().background(c.bg)) {
        Spacer(Modifier.windowInsetsTopHeight(WindowInsets.statusBars))

        // Hills 风格顶部大标题 + 右上「+」与「⋮」
        Row(
            Modifier.fillMaxWidth().padding(start = hPad, end = Sp.x8, top = Sp.x12, bottom = Sp.x8),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                "服务器",
                Modifier.weight(1f),
                color = c.fg,
                fontSize = 28.sp,
                fontWeight = FontWeight.Bold,
            )
            LpIconButton(LpIcons.plus, "添加服务器") { nav.navigate(Route.AddServer) }
            Box {
                LpIconButton(LpIcons.more, "更多选项") { topMoreOpen = true }
                LpFloatingMenu(topMoreOpen, { topMoreOpen = false }, MenuAnchor.DropdownEnd) {
                    LpFloatingMenuItem(LpIcons.refresh, "刷新连通状态") { topMoreOpen = false; reload++ }
                    LpFloatingMenuItem(LpIcons.shield, "API 生效范围") { topMoreOpen = false; nav.navigate(Route.SettingsSub("api")) }
                    LpFloatingMenuItem(LpIcons.clock, "本地观看历史") { topMoreOpen = false; nav.navigate(Route.History) }
                }
            }
        }

        if (accounts.isEmpty()) {
            EmptyState(
                "还没有添加服务器",
                "点击右上角「+」添加 Emby、极影视或夸克网盘即可开始观影。",
                LpIcons.serverPlay,
                "添加服务器",
                onAction = { nav.navigate(Route.AddServer) },
            )
        } else {
            LazyColumn(
                Modifier.weight(1f).fillMaxWidth().onGloballyPositioned { coords ->
                    val rect = coords.boundsInRoot()
                    listViewportTop = rect.top
                    listViewportBottom = rect.bottom
                },
                state = list,
                contentPadding = PaddingValues(top = Sp.x6, bottom = bottomPad),
            ) {
                // 双列 / 多列卡片网格（支持长按拖动自由换位）
                if (primaryAccounts.isNotEmpty()) {
                    item(key = "primary-grid", contentType = "primary-grid") {
                        BoxWithConstraints(
                            Modifier.fillMaxWidth().padding(horizontal = hPad, vertical = 6.dp),
                        ) {
                            val colGap = 12.dp
                            val rowGap = 12.dp
                            val cellH = 106.dp
                            val cellW = ((maxWidth - colGap * (gridCols - 1)) / gridCols).coerceAtLeast(1.dp)
                            val density = LocalDensity.current
                            val cellWPx = with(density) { cellW.toPx() }
                            val cellHPx = with(density) { cellH.toPx() }
                            val colGapPx = with(density) { colGap.toPx() }
                            val rowGapPx = with(density) { rowGap.toPx() }
                            val stepXPx = cellWPx + colGapPx
                            val stepYPx = cellHPx + rowGapPx
                            val rowCount = (primaryAccounts.size + gridCols - 1) / gridCols
                            val totalHeight = cellH * rowCount + rowGap * (rowCount - 1).coerceAtLeast(0)

                            var gridTopInRoot by remember { mutableFloatStateOf(0f) }
                            val latestPrimary by rememberUpdatedState(primaryAccounts)
                            val latestMove by rememberUpdatedState(::movePrimaryServer)

                            fun slotOffsetPx(slotIdx: Int): Offset {
                                val col = slotIdx % gridCols
                                val row = slotIdx / gridCols
                                return Offset(col * stepXPx, row * stepYPx)
                            }

                            fun hitSlotAt(pos: Offset, count: Int): Int {
                                if (count <= 0 || pos.x < 0f || pos.y < 0f) return -1
                                val col = (pos.x / stepXPx).toInt()
                                val row = (pos.y / stepYPx).toInt()
                                if (col !in 0 until gridCols) return -1
                                val inX = pos.x - col * stepXPx
                                val inY = pos.y - row * stepYPx
                                if (inX > cellWPx || inY > cellHPx) return -1
                                val idx = row * gridCols + col
                                return if (idx in 0 until count) idx else -1
                            }

                            fun syncDragTarget() {
                                val id = draggingId ?: return
                                val order = dragOrder ?: return
                                if (order.size <= 1) return
                                val currentIdx = order.indexOf(id)
                                if (currentIdx < 0) return
                                val centerX = dragOriginSlot.x + dragOffset.x + cellWPx / 2f
                                val centerY = dragOriginSlot.y + dragOffset.y + cellHPx / 2f
                                val maxRow = (order.size - 1) / gridCols
                                val col = ((centerX + colGapPx / 2f) / stepXPx).toInt().coerceIn(0, gridCols - 1)
                                val row = ((centerY + rowGapPx / 2f) / stepYPx).toInt().coerceIn(0, maxRow)
                                val targetIdx = (row * gridCols + col).coerceIn(0, order.lastIndex)
                                if (targetIdx != currentIdx) {
                                    dragOrder = order.toMutableList().apply {
                                        add(targetIdx, removeAt(currentIdx))
                                    }
                                    haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                                }
                            }

                            // 拖到视口上下边缘时自动平滑滚动列表，保持卡片紧贴手指
                            LaunchedEffect(draggingId, cellHPx) {
                                if (draggingId == null) return@LaunchedEffect
                                val edgePx = with(density) { 64.dp.toPx() }
                                while (draggingId != null) {
                                    val vpH = listViewportBottom - listViewportTop
                                    if (vpH > edgePx * 2f) {
                                        val cardTop = gridTopInRoot + dragOriginSlot.y + dragOffset.y
                                        val cardBottom = cardTop + cellHPx
                                        val delta = when {
                                            cardTop < listViewportTop + edgePx && list.canScrollBackward -> {
                                                val ratio = ((listViewportTop + edgePx - cardTop) / edgePx).coerceIn(0f, 1f)
                                                -(4f + 12f * ratio)
                                            }
                                            cardBottom > listViewportBottom - edgePx && list.canScrollForward -> {
                                                val ratio = ((cardBottom - (listViewportBottom - edgePx)) / edgePx).coerceIn(0f, 1f)
                                                4f + 12f * ratio
                                            }
                                            else -> 0f
                                        }
                                        if (delta != 0f) {
                                            val consumed = list.scrollBy(delta)
                                            if (consumed != 0f) {
                                                dragOffset = dragOffset.copy(y = dragOffset.y + consumed)
                                                syncDragTarget()
                                            }
                                        }
                                    }
                                    delay(16L)
                                }
                            }

                            Box(
                                Modifier
                                    .fillMaxWidth()
                                    .height(totalHeight)
                                    .onGloballyPositioned { gridTopInRoot = it.boundsInRoot().top }
                                    .pointerInput(gridCols, cellWPx, cellHPx) {
                                        detectDragGesturesAfterLongPress(
                                            onDragStart = { startPos ->
                                                val cur = latestPrimary
                                                if (cur.size <= 1) return@detectDragGesturesAfterLongPress
                                                val hitIdx = hitSlotAt(startPos, cur.size)
                                                if (hitIdx < 0) return@detectDragGesturesAfterLongPress
                                                val acc = cur[hitIdx]
                                                menuForId = null
                                                draggingId = acc.id
                                                dragOrder = cur.map { it.id }
                                                dragOriginSlot = slotOffsetPx(hitIdx)
                                                dragOffset = Offset.Zero
                                                haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                                            },
                                            onDrag = { change, dragAmount ->
                                                if (draggingId == null) return@detectDragGesturesAfterLongPress
                                                change.consume()
                                                dragOffset += dragAmount
                                                syncDragTarget()
                                            },
                                            onDragEnd = {
                                                val id = draggingId
                                                val finalOrder = dragOrder
                                                lastDragEndMs = SystemClock.uptimeMillis()
                                                draggingId = null
                                                dragOrder = null
                                                dragOffset = Offset.Zero
                                                if (id != null && finalOrder != null) {
                                                    val cur = latestPrimary
                                                    val fromIdx = cur.indexOfFirst { it.id == id }
                                                    val toIdx = finalOrder.indexOf(id)
                                                    if (fromIdx >= 0 && toIdx >= 0 && fromIdx != toIdx) {
                                                        latestMove(fromIdx, toIdx)
                                                    }
                                                }
                                            },
                                            onDragCancel = {
                                                lastDragEndMs = SystemClock.uptimeMillis()
                                                draggingId = null
                                                dragOrder = null
                                                dragOffset = Offset.Zero
                                            },
                                        )
                                    },
                            ) {
                                val activeOrder = dragOrder
                                primaryAccounts.forEachIndexed { primaryIdx, a ->
                                    key(a.id) {
                                        val isDragging = draggingId == a.id
                                        val visualIdx = activeOrder?.indexOf(a.id)?.takeIf { it >= 0 } ?: primaryIdx
                                        val targetPos = slotOffsetPx(visualIdx)
                                        val animPos = remember { Animatable(targetPos, Offset.VectorConverter) }

                                        LaunchedEffect(isDragging, dragOffset, dragOriginSlot) {
                                            if (isDragging) {
                                                animPos.snapTo(dragOriginSlot + dragOffset)
                                            }
                                        }
                                        LaunchedEffect(targetPos, isDragging, cellWPx) {
                                            if (!isDragging && animPos.value != targetPos) {
                                                animPos.animateTo(
                                                    targetPos,
                                                    animationSpec = spring(
                                                        stiffness = Spring.StiffnessMediumLow,
                                                        dampingRatio = 0.85f,
                                                    ),
                                                )
                                            }
                                        }

                                        val visualCol = visualIdx % gridCols
                                        val isMediaSrv = a.kind.orEmpty().lowercase().let { k ->
                                            k.isEmpty() || k == "emby" || k == "uhd"
                                        }
                                        val apiMuted = isMediaSrv && apiScopeMode == "selected" && normSrv(a.server) !in apiAllowedServers
                                        val menuAnchor = if (gridCols > 1 && visualCol == gridCols - 1) MenuAnchor.CardEnd else MenuAnchor.CardStart
                                        val renderPos = if (isDragging) dragOriginSlot + dragOffset else animPos.value

                                        ServerGridCard(
                                            a = a,
                                            state = status[a.id],
                                            active = a.isActive,
                                            apiMuted = apiMuted,
                                            isDragging = isDragging,
                                            anyDragging = draggingId != null,
                                            menuOpen = draggingId == null && menuForId == a.id,
                                            menuAnchor = menuAnchor,
                                            onDismissMenu = { menuForId = null },
                                            menuContent = { renderServerMenu(a) },
                                            modifier = Modifier
                                                .width(cellW)
                                                .offset { IntOffset(renderPos.x.roundToInt(), renderPos.y.roundToInt()) }
                                                .zIndex(if (isDragging) 10f else 0f),
                                            onTap = {
                                                if (draggingId != null || SystemClock.uptimeMillis() - lastDragEndMs < 250L) return@ServerGridCard
                                                if (!a.isActive) switchTo(a)
                                                else {
                                                    haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                                                    menuForId = a.id
                                                }
                                            },
                                            onMenu = {
                                                if (draggingId != null || SystemClock.uptimeMillis() - lastDragEndMs < 250L) return@ServerGridCard
                                                haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                                                menuForId = a.id
                                            },
                                        )
                                    }
                                }
                            }
                        }
                    }
                }

                // 插件数据源分组（折叠保留）
                pluginAccounts.groupBy { it.plugin.str("group") ?: "" }.forEach { (group, rows) ->
                    val gname = rows.first().plugin.str("group_name")?.takeIf { it.isNotEmpty() }
                        ?: rows.first().plugin.str("plugin_id") ?: ""
                    val open = groupOpen[group] ?: rows.any { it.isActive }
                    item("g:$group") {
                        SourceGroupHeader(gname, rows.size, open, rows.first().plugin.str("plugin_id") ?: "", group,
                            onToggle = { groupOpen[group] = !open }) { reload++ }
                    }
                    if (open) items(rows, key = { it.id }) { a ->
                        val why = a.plugin.str("unavailable").orEmpty()
                        ServerCard(
                            a.copy(remark = if (why.isNotEmpty()) why else if (a.plugin.bool("last_failed")) "上次打开失败" else null),
                            if (a.plugin.bool("last_failed")) "down" else null,
                            a.isActive,
                            menuOpen = menuForId == a.id,
                            onDismissMenu = { menuForId = null },
                            menuContent = { renderServerMenu(a) },
                            onTap = { if (why.isNotEmpty()) app.toast(why) else if (!a.isActive) switchTo(a) },
                            onLong = {
                                haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                                menuForId = a.id
                            },
                        )
                    }
                }

                item("hint") {
                    Dim3(
                        "点按卡片切换当前服务器，长按卡片可拖动换位置，点击卡片右下「⋮」管理线路、图标、API 白名单等选项。",
                        Modifier.padding(horizontal = hPad, vertical = Sp.x16),
                    )
                }
            }
        }
    }

    // 媒体库统计弹窗
    statsFor?.let { a ->
        ServerStatsDialog(a) { statsFor = null }
    }

    editFor?.let { a -> EditDialog(a, { editFor = null }) { oldId -> iconCache.remove(oldId); reload++; app.notifyInvalidate("accounts") } }
    hostFor?.let { a ->
        var host by remember(a.id) { mutableStateOf(a.plugin.str("host_override").orEmpty()) }
        LpDialog({ hostFor = null }, "修改地址") {
            Dim3("站点换了域名时填新地址,插件请求会改用它。留空 = 用配置里的地址。", maxLines = 3)
            Spacer(Modifier.height(Sp.x10))
            LpField(host, { host = it }, "新地址")
            Spacer(Modifier.height(Sp.x16))
            LpButton("保存", {
                scope.launch {
                    runCatching { app.call("source.setHost", args("server_id" to a.id, "host" to host.trim())) }
                        .onSuccess { app.toast("已保存"); app.notifyInvalidate("accounts") }.onFailure { app.report(it) }
                    hostFor = null
                }
            })
        }
    }
    iconFor?.let { a -> IconDialog(a, { iconFor = null }) { iconCache.remove(a.id); reload++; app.notifyInvalidate("accounts") } }

    confirmDelete?.let { a ->
        LpDialog({ confirmDelete = null }, "删除「${a.name}」?") {
            Body("这台服务器的账号、备注、图标和线路都会一起删掉。已下载的文件不受影响。")
            Spacer(Modifier.height(Sp.x16))
            Row(horizontalArrangement = Arrangement.spacedBy(Sp.x10)) {
                LpButton("取消", { confirmDelete = null }, Modifier.weight(1f), BtnKind.Secondary)
                LpButton("删除", {
                    scope.launch {
                        runCatching { app.call("account.removeAccount", args("server_id" to a.id)) }
                            .onSuccess { reload++; app.refreshSession(); app.notifyInvalidate("accounts") }
                            .onFailure { app.report(it) }
                        confirmDelete = null
                    }
                }, Modifier.weight(1f), BtnKind.Danger)
            }
        }
    }
}

@Composable
private fun ServerGridCard(
    a: Account,
    state: String?,
    active: Boolean,
    apiMuted: Boolean,
    isDragging: Boolean,
    anyDragging: Boolean,
    menuOpen: Boolean,
    menuAnchor: MenuAnchor,
    onDismissMenu: () -> Unit,
    menuContent: @Composable ColumnScope.() -> Unit,
    modifier: Modifier = Modifier,
    onTap: () -> Unit,
    onMenu: () -> Unit,
) {
    val c = Lp.colors
    val icon = rememberServerIcon(a.id)
    val shape = RoundedCornerShape(16.dp)
    val dragScale by animateFloatAsState(
        if (isDragging) 1.04f else 1f,
        spring(stiffness = Spring.StiffnessMedium, dampingRatio = 0.78f),
        label = "srvDragScale",
    )
    val dragElev by animateDpAsState(
        if (isDragging) 14.dp else 0.dp,
        spring(stiffness = Spring.StiffnessMedium),
        label = "srvDragElev",
    )
    val cardAlpha by animateFloatAsState(
        when {
            isDragging -> 0.96f
            anyDragging -> 0.88f
            else -> 1f
        },
        spring(stiffness = Spring.StiffnessMedium),
        label = "srvDragAlpha",
    )
    val borderColor = when {
        isDragging -> c.acc
        active -> c.acc.copy(alpha = 0.70f)
        else -> c.line
    }
    val borderWidth = when {
        isDragging -> 1.6.dp
        active -> 1.2.dp
        else -> Dim.hairline
    }
    val bgColor = if (active && !c.isDark) c.acc.copy(alpha = 0.06f) else c.s1
    val subText: String = when {
        active -> "当前使用"
        !a.remark.isNullOrBlank() -> a.remark.orEmpty()
        a.kind.equals("quark", ignoreCase = true) -> "夸克网盘"
        a.kind.equals("local", ignoreCase = true) -> "本机文件夹"
        !a.userName.isNullOrBlank() -> a.userName.orEmpty()
        else -> "点击切换"
    }

    Box(modifier) {
        Column(
            Modifier.fillMaxWidth()
                .height(106.dp)
                .graphicsLayer {
                    scaleX = dragScale
                    scaleY = dragScale
                    alpha = cardAlpha
                    shadowElevation = dragElev.toPx()
                    this.shape = shape
                    clip = false
                }
                .clip(shape)
                .background(bgColor)
                .border(borderWidth, borderColor, shape)
                .clickable(onClick = onTap)
                .padding(start = 14.dp, end = 10.dp, top = 12.dp, bottom = 10.dp),
            verticalArrangement = Arrangement.SpaceBetween,
        ) {
            Row(
                Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(Modifier.weight(1f).padding(end = 6.dp)) {
                    Text(
                        a.name,
                        color = c.fg,
                        fontSize = 15.5.sp,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    if (apiMuted) {
                        Text(
                            "API 已屏蔽",
                            color = c.fg3,
                            fontSize = 10.5.sp,
                            maxLines = 1,
                            modifier = Modifier.padding(top = 2.dp),
                        )
                    }
                }
                Box(Modifier.size(34.dp), contentAlignment = Alignment.Center) {
                    if (icon != null) Image(icon, null, Modifier.fillMaxSize(), contentScale = ContentScale.Fit)
                    else ServerBrandBadge(a, Modifier.size(28.dp))
                }
            }
            Row(
                Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box(
                    Modifier.size(7.dp)
                        .clip(RoundedCornerShape(R.pill))
                        .background(
                            when (state) {
                                "ok", "up" -> c.ok
                                "down" -> c.bad
                                else -> if (active) c.acc else c.line2
                            }
                        )
                )
                Spacer(Modifier.width(6.dp))
                Text(
                    subText,
                    Modifier.weight(1f),
                    color = if (active) c.acc else c.fg3,
                    fontSize = 12.sp,
                    fontWeight = if (active) FontWeight.Medium else FontWeight.Normal,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Box(
                    Modifier.size(28.dp)
                        .clip(RoundedCornerShape(R.pill))
                        .pressable(onMenu),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(LpIcons.more, "服务器选项", Modifier.size(16.dp), tint = c.fg3)
                }
            }
        }
        LpFloatingMenu(
            open = menuOpen,
            onDismiss = onDismissMenu,
            anchor = menuAnchor,
            content = menuContent,
        )
    }
}

@Composable
private fun ServerStatsDialog(a: Account, onClose: () -> Unit) {
    val app = LocalApp.current
    val c = Lp.colors
    var loading by remember(a.id) { mutableStateOf(true) }
    var err by remember(a.id) { mutableStateOf<String?>(null) }
    var movie by remember(a.id) { mutableStateOf(0L) }
    var series by remember(a.id) { mutableStateOf(0L) }
    var episode by remember(a.id) { mutableStateOf(0L) }

    LaunchedEffect(a.id) {
        loading = true
        err = null
        runCatching { app.call("emby.counts", args("server_id" to a.id)) }
            .onSuccess { v ->
                val o = v.obj()
                movie = o.long("movie") ?: 0L
                series = o.long("series") ?: 0L
                episode = o.long("episode") ?: 0L
            }
            .onFailure { err = it.message ?: "无法获取媒体库统计" }
        loading = false
    }

    LpDialog(onClose, "${a.name} · 媒体库统计") {
        when {
            loading -> Dim2("正在读取服务器统计…")
            err != null -> Dim2("读取失败：$err")
            else -> Row(
                Modifier.fillMaxWidth().padding(vertical = Sp.x8),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                listOf("电影" to movie, "剧集" to series, "分集" to episode).forEach { (lbl, cnt) ->
                    Column(
                        Modifier.weight(1f)
                            .clip(RoundedCornerShape(12.dp))
                            .background(c.s2)
                            .padding(vertical = 12.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                    ) {
                        Text("$cnt", color = c.fg, fontSize = 20.sp, fontWeight = FontWeight.Bold)
                        Spacer(Modifier.height(2.dp))
                        Text(lbl, color = c.fg3, fontSize = 12.sp)
                    }
                }
            }
        }
        Spacer(Modifier.height(Sp.x12))
        LpButton("关闭", onClose, Modifier.fillMaxWidth(), BtnKind.Secondary)
    }
}

@Composable
private fun ServerCard(
    a: Account,
    state: String?,
    active: Boolean,
    menuOpen: Boolean = false,
    onDismissMenu: () -> Unit = {},
    menuContent: @Composable ColumnScope.() -> Unit = {},
    onTap: () -> Unit,
    onLong: (androidx.compose.ui.geometry.Offset) -> Unit,
) {
    val c = Lp.colors
    val icon = rememberServerIcon(a.id)
    val latestTap by rememberUpdatedState(onTap)
    val latestLong by rememberUpdatedState(onLong)
    Box(Modifier.fillMaxWidth()) {
        Panel(Modifier.padding(horizontal = Sp.x16, vertical = Sp.x6), solid = 1.4f) {
            Row(
                Modifier.fillMaxWidth()
                    .pointerInput(a.id) {
                        detectTapGestures(onTap = { latestTap() }, onLongPress = { latestLong(it) })
                    }
                    .padding(Sp.x16),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box(Modifier.size(36.dp), contentAlignment = Alignment.Center) {
                    if (icon != null) Image(icon, null, Modifier.fillMaxSize(), contentScale = ContentScale.Fit)
                    else ServerBrandBadge(a, Modifier.size(30.dp))
                }
                Spacer(Modifier.padding(horizontal = Sp.x6))
                Column(Modifier.weight(1f)) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Body(a.name, maxLines = 1)
                        if (active) {
                            Spacer(Modifier.padding(horizontal = Sp.x4))
                            Text("当前", Modifier.clip(RoundedCornerShape(R.sm))
                                .background(c.accDim).padding(horizontal = 6.dp, vertical = 1.dp),
                                color = c.acc, fontSize = 10.sp)
                        }
                    }
                    a.remark?.takeIf { it.isNotBlank() }?.let { Dim3(it, Modifier.padding(top = Sp.x2)) }
                }
                Box(Modifier.size(8.dp).clip(RoundedCornerShape(R.pill)).background(
                    when (state) { "ok", "up" -> c.ok; "down" -> c.bad; else -> c.line2 }
                ))
            }
        }
        LpFloatingMenu(
            open = menuOpen,
            onDismiss = onDismissMenu,
            anchor = MenuAnchor.CardStart,
            content = menuContent,
        )
    }
}

/**
 * 编辑弹窗：支持服务器名称 / 服务器地址（Emby/UHD）/ 账号 / 密码 / 备注。
 *
 * - 修改地址通过 `account.updateAccount(server=...)` 原子迁移主地址、主线路、图标与白名单。
 * - 改账号 / 密码必须走 `emby.relogin`(真登一次换 token),不是 `emby.login`。
 */
@Composable
private fun EditDialog(a: Account, onClose: () -> Unit, onSaved: (String) -> Unit) {
    val app = LocalApp.current
    val scope = rememberCoroutineScope()
    val isMediaSrv = a.plugin == null && a.kind.orEmpty().lowercase().let { k ->
        k.isEmpty() || k == "emby" || k == "uhd"
    }
    var name by remember { mutableStateOf(a.name) }
    var serverUrl by remember { mutableStateOf(a.server) }
    var user by remember { mutableStateOf(a.userName.orEmpty()) }
    var pass by remember { mutableStateOf("") }
    var remark by remember { mutableStateOf(a.remark.orEmpty()) }
    var busy by remember { mutableStateOf(false) }

    LpDialog(onClose, "编辑服务器") {
        LpField(name, { name = it }, "服务器名称", label = "服务器名称")
        if (isMediaSrv) {
            Spacer(Modifier.height(Sp.x10))
            LpField(serverUrl, { serverUrl = it }, "https://example.com:8096", label = "服务器地址")
            Spacer(Modifier.height(Sp.x10))
            LpField(user, { user = it }, "账号", label = "账号")
            Spacer(Modifier.height(Sp.x10))
            LpField(pass, { pass = it }, "留空则不改", password = true, label = "密码")
        }
        Spacer(Modifier.height(Sp.x10))
        LpField(remark, { remark = it }, "给自己看的备注", label = "备注")
        Spacer(Modifier.height(Sp.x16))
        Row(horizontalArrangement = Arrangement.spacedBy(Sp.x10)) {
            LpButton("取消", onClose, Modifier.weight(1f), BtnKind.Secondary)
            LpButton("保存", {
                busy = true
                scope.launch {
                    runCatching {
                        val trimmedUrl = serverUrl.trim()
                        val updPairs = mutableListOf<Pair<String, Any>>(
                            "server_id" to a.id,
                            "name" to name,
                            "remark" to remark,
                        )
                        val urlChanged = isMediaSrv && trimmedUrl.isNotEmpty() && trimmedUrl != a.server
                        if (urlChanged) {
                            updPairs += "server" to trimmedUrl
                        }
                        val updatedList = app.call("account.updateAccount", args(*updPairs.toTypedArray()))
                        val effectiveId = if (urlChanged) {
                            val normTarget = trimmedUrl.trimEnd('/')
                            Account.list(updatedList)
                                .firstOrNull { it.server.trimEnd('/') == normTarget }
                                ?.id ?: trimmedUrl
                        } else {
                            a.id
                        }
                        // 账号 / 密码变了才 relogin,而且必须**在 updateAccount 之后**
                        if (isMediaSrv && (pass.isNotBlank() || user != a.userName.orEmpty())) {
                            app.call("emby.relogin",
                                args("server_id" to effectiveId, "username" to user, "password" to pass))
                        }
                    }.onSuccess { onSaved(a.id); app.refreshSession(); onClose() }
                        .onFailure { app.report(it) }
                    busy = false
                }
            }, Modifier.weight(1f), loading = busy)
        }
    }
}

/** 一条线路。`synthetic` = 账号根本没有线路表,这一行是补出来的主线,不能改名。 */
private data class Line(
    val index: Int, val url: String, val name: String,
    val active: Boolean, val synthetic: Boolean = false,
)

/**
 * 服务器线路(U1.9b)。
 *
 * ★ **要显示具体地址**【用户 2026-09-06 改口:之前定的是「任何地方不展示线路地址」】。
 *   只写「线路一 / 线路二 / 生效中」的时候,用户根本认不出哪条是哪条 ——
 *   两条名字一样的线路在界面上是同一行。
 * ★ **长按改名** —— 核心层只有整表替换(`account.setLines`),所以改一条名字
 *   要把整张表原样送回去。★ 它按 **url** 找回生效线路,所以改名不会把当前线路切走。
 * ★ 「同步线路」和「测延迟」是**两个按钮两回事**。
 * ★ 服主没部署同步服务是常态,**404 不能当错误弹**。
 */
@Composable
fun LinesPage(nav: NavController, entry: NavBackStackEntry) {
    val route = entry.toRoute<Route.Lines>()
    val app = LocalApp.current
    val scope = rememberCoroutineScope()

    var lines by remember { mutableStateOf<List<Line>>(emptyList()) }
    var latency by remember { mutableStateOf<Map<String, Long?>>(emptyMap()) }
    var editing by remember { mutableStateOf<Line?>(null) }
    var addingLine by remember { mutableStateOf(false) }
    var reload by remember { mutableStateOf(0) }

    /* ☠ 线路表**从账号里读,不从 probeLines 读**:`LineProbe` 只发 index / ms / url,
       没有 name 也没有 active。照那两个不存在的字段取值 = 线路名恒「线路 N」、
       当前线路永远标不出来 —— 上一版就是这样。探测那条命令只负责延迟。 */
    LaunchedEffect(reload) {
        val acc = runCatching { app.call("account.listAccounts") }.getOrNull()
            .arr().firstOrNull { it.obj().str("server") == route.serverId }.obj()
        val activeIndex = acc.long("active_line")?.toInt() ?: 0
        lines = acc?.get("lines").arr().mapIndexedNotNull { i, e ->
            val o = e.obj() ?: return@mapIndexedNotNull null
            val url = o.str("url") ?: return@mapIndexedNotNull null
            Line(i, url, o.str("name")?.takeIf { it.isNotBlank() } ?: "线路 ${i + 1}",
                i == activeIndex)
        }
        // 线路表为空 = 单线路形态,补出一行可见主线(它不在表里,所以不能改名)
        if (lines.isEmpty()) {
            lines = listOf(Line(0, route.serverId, "主线路", true, synthetic = true))
        }
    }

    suspend fun saveNames(updated: List<Line>) {
        val payload = JsonObject(mapOf(
            "server_id" to JsonPrimitive(route.serverId),
            "lines" to JsonArray(updated.map {
                JsonObject(mapOf(
                    "name" to JsonPrimitive(it.name),
                    "url" to JsonPrimitive(it.url),
                ))
            }),
        ))
        app.call("account.setLines", payload)
    }

    LpScaffold(route.name, subtitle = "服务器线路", onBack = { nav.popBackStack() }, scrolled = true) { pad ->
        Column(
            Modifier.fillMaxSize()
                .verticalScroll(androidx.compose.foundation.rememberScrollState())
                .padding(pad),
        ) {
            Row(Modifier.padding(Sp.x16), horizontalArrangement = Arrangement.spacedBy(Sp.x10)) {
                LpButton("同步线路", {
                    scope.launch {
                        runCatching { app.call("account.syncLines", args("server_id" to route.serverId)) }
                            .onSuccess { reload++; app.toast("线路已同步", ToastKind.Ok) }
                            // 404 是常态:服主没部署同步服务。不当错误弹
                            .onFailure { e ->
                                val code = (e as? xyz.linplayer.app.core.CoreException)?.code
                                if (code == "E_NOTFOUND") app.toast("这台服务器没有提供线路同步")
                                else app.report(e)
                            }
                    }
                }, kind = BtnKind.Secondary)
                LpButton("测延迟", {
                    scope.launch {
                        lines.forEach { l ->
                            latency = latency + (l.url to null)
                            val r = runCatching {
                                app.call("account.probeLine",
                                    args("server_id" to route.serverId, "index" to l.index))
                            }.getOrNull()
                            latency = latency + (l.url to (r.obj().dbl("ms")?.toLong()))
                        }
                    }
                }, kind = BtnKind.Secondary)
                LpButton("新增线路", { addingLine = true }, kind = BtnKind.Secondary)
            }
            Panel(Modifier.padding(horizontal = Sp.x16)) {
                lines.forEach { l ->
                    if (l.index > 0) Hairline()
                    LineRow(
                        l,
                        // 三态:未探(空)/ 探过不通(「—」,**不装成 0 ms**)/ 毫秒数
                        ms = latency[l.url]?.let { "$it ms" } ?: if (l.url in latency) "—" else "",
                        onTap = {
                            scope.launch {
                                runCatching {
                                    app.call("account.setActiveLine",
                                        args("server_id" to route.serverId, "index" to l.index))
                                }.onSuccess { reload++; app.refreshSession() }
                                    .onFailure { app.report(it) }
                            }
                        },
                        onLong = { editing = l },
                    )
                }
            }
            Dim3("点一下切到这条线路，长按可修改名称/地址或删除备用线路。",
                Modifier.padding(horizontal = Sp.x26, vertical = Sp.x12))
        }
    }

    editing?.let { l ->
        var name by remember(l.index, l.url) { mutableStateOf(l.name) }
        var url by remember(l.index, l.url) { mutableStateOf(l.url) }
        LpDialog({ editing = null }, "编辑线路") {
            LpField(name, { name = it }, "给这条线路起个名字", label = "名称")
            Spacer(Modifier.height(Sp.x10))
            LpField(url, { url = it }, "https://example.com:8096", label = "线路地址")
            Spacer(Modifier.height(Sp.x16))
            Row(horizontalArrangement = Arrangement.spacedBy(Sp.x10)) {
                if (lines.size > 1) {
                    LpButton("删除", {
                        scope.launch {
                            runCatching {
                                saveNames(lines.filterNot { it.index == l.index })
                            }.onSuccess {
                                editing = null; reload++; app.refreshSession()
                            }.onFailure { app.report(it) }
                        }
                    }, Modifier.weight(1f), BtnKind.Danger)
                } else {
                    LpButton("取消", { editing = null }, Modifier.weight(1f), BtnKind.Secondary)
                }
                LpButton("保存", {
                    val nextUrl = url.trim()
                    if (nextUrl.isEmpty()) {
                        app.toast("请输入线路地址", ToastKind.Error)
                        return@LpButton
                    }
                    scope.launch {
                        runCatching {
                            saveNames(lines.map {
                                if (it.index == l.index) it.copy(name = name.trim().ifEmpty { it.name }, url = nextUrl, synthetic = false)
                                else it
                            })
                        }.onSuccess {
                            editing = null; reload++; app.refreshSession()
                        }.onFailure { app.report(it) }
                    }
                }, Modifier.weight(1f))
            }
        }
    }

    if (addingLine) {
        var newName by remember { mutableStateOf("") }
        var newUrl by remember { mutableStateOf("") }
        LpDialog({ addingLine = false }, "新增备用线路") {
            LpField(newName, { newName = it }, "例如：电信直连 / 备用节点", label = "名称")
            Spacer(Modifier.height(Sp.x10))
            LpField(newUrl, { newUrl = it }, "https://example.com:8096", label = "线路地址")
            Spacer(Modifier.height(Sp.x16))
            Row(horizontalArrangement = Arrangement.spacedBy(Sp.x10)) {
                LpButton("取消", { addingLine = false }, Modifier.weight(1f), BtnKind.Secondary)
                LpButton("添加", {
                    val trimmed = newUrl.trim()
                    if (trimmed.isEmpty()) {
                        app.toast("请输入线路地址", ToastKind.Error)
                        return@LpButton
                    }
                    val label = newName.trim().ifEmpty { "线路 ${lines.size + 1}" }
                    scope.launch {
                        runCatching {
                            saveNames(lines + Line(lines.size, trimmed, label, false))
                        }.onSuccess {
                            addingLine = false; reload++; app.toast("已添加线路", ToastKind.Ok)
                        }.onFailure { app.report(it) }
                    }
                }, Modifier.weight(1f))
            }
        }
    }
}

/** 线路一行:名字 + **真实地址** + 延迟。地址用等宽小字,一行放不下就掐中间。 */
@Composable
private fun LineRow(l: Line, ms: String, onTap: () -> Unit, onLong: () -> Unit) {
    val c = Lp.colors
    Row(
        Modifier.fillMaxWidth().combinedClickable(onClick = onTap, onLongClick = onLong)
            .padding(horizontal = Sp.x16, vertical = Sp.x12),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Body(l.name, maxLines = 1)
                if (l.active) {
                    Spacer(Modifier.padding(horizontal = Sp.x4))
                    Text("生效中", Modifier.clip(RoundedCornerShape(R.sm))
                        .background(c.accDim).padding(horizontal = 6.dp, vertical = 1.dp),
                        color = c.acc, fontSize = 10.sp)
                }
            }
            Text(
                l.url, color = c.fg3, fontSize = 11.5.sp, maxLines = 1,
                overflow = TextOverflow.MiddleEllipsis,
                fontFamily = androidx.compose.ui.text.font.FontFamily.Monospace,
                modifier = Modifier.padding(top = Sp.x2),
            )
        }
        if (ms.isNotEmpty()) Dim3(ms, Modifier.padding(start = Sp.x8))
    }
}

/**
 * 编辑服务器图标
 * 【用户定 2026-09-12:「服务器编辑的弹窗增加编辑图标功能,支持本地添加、网络源添加,
 * 同时允许用户自己添加网络源」】。安卓端此前**一个图标入口都没有**。
 *
 * ★ 内置源的地址**不显示** —— 它走编译期注入,摆到界面上等于把它抄进用户的截图里。
 *   只报条数,和「这个构建没配源」分得开就够了。
 */
@Composable
private fun IconDialog(a: Account, onClose: () -> Unit, onChanged: () -> Unit) {
    val app = LocalApp.current
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    var lib by remember { mutableStateOf<JsonObject?>(null) }
    var q by remember { mutableStateOf("") }
    var newSrc by remember { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }

    suspend fun load(force: Boolean) {
        lib = runCatching { app.call("prefs.iconLibrary", args("force" to force)) }.getOrNull().obj()
    }
    LaunchedEffect(Unit) { load(false) }

    /* 本地图片走 SAF。**类型过滤放到最宽**:实测各家文件管理器给图片的 MIME
       五花八门,只收图片类型的表现是「选择器里一张图都看不见」——
       一个打不开的入口。是不是真图片由核心层那一步判。
       ★ 注释里别写「斜杠星」那个通配:Kotlin 的块注释**会嵌套**,
         它会当场再开一层,把后面整个文件吞掉(本轮实测踩过)。 */
    val pick = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri == null) return@rememberLauncherForActivityResult
        scope.launch {
            val path = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) { copyToCache(ctx, uri) }
            if (path == null) { app.toast("这张图读不出来", ToastKind.Error); return@launch }
            runCatching {
                app.call("account.setAccountIconFile", args("server_id" to a.id, "file_path" to path))
            }.onSuccess { onChanged(); app.toast("图标已换", ToastKind.Ok); onClose() }
                .onFailure { app.report(it) }
        }
    }

    suspend fun use(url: String) {
        runCatching {
            // 先清缓存再写地址:不清的话旧图标还在缓存里,选了新的也不换 ——
            // 表现是「点了没反应」,而配置其实已经改了
            app.call("account.clearAccountIcon", args("server_id" to a.id))
            app.call("account.updateAccount", args("server_id" to a.id, "icon_url" to url))
        }.onSuccess { onChanged(); app.toast("图标已换", ToastKind.Ok); onClose() }
            .onFailure { app.report(it) }
    }

    val items = remember(lib, q) {
        lib?.get("items").arr().mapNotNull { it.obj() }
            .filter { q.isBlank() || (it.str("name") ?: "").contains(q, ignoreCase = true) }
    }
    val sources = lib.strList("sources")
    val builtin = lib.long("builtin") ?: 0L

    LpDialog(onClose, "编辑图标") {
        Row(horizontalArrangement = Arrangement.spacedBy(Sp.x10)) {
            LpButton("本地图片", { pick.launch(arrayOf("*/*")) }, Modifier.weight(1f), BtnKind.Secondary)
            LpButton("恢复默认", {
                scope.launch {
                    runCatching {
                        app.call("account.clearAccountIcon", args("server_id" to a.id))
                        app.call("account.updateAccount", args("server_id" to a.id, "icon_url" to ""))
                    }.onSuccess { onChanged(); onClose() }.onFailure { app.report(it) }
                }
            }, Modifier.weight(1f), BtnKind.Secondary)
        }
        Spacer(Modifier.height(Sp.x10))
        LpField(q, { q = it }, "搜图标名…", label = "图标库")
        Spacer(Modifier.height(Sp.x10))
        when {
            lib == null -> Dim2("正在取图标库…")
            // 「这个构建没配源」和「拉取失败」要分开说:前者点一百次刷新也没用
            items.isEmpty() && builtin == 0L && sources.isEmpty() ->
                Dim2("还没有任何图标源。可以在下面加一个,或者直接选本地图片。")
            items.isEmpty() -> Dim2("没有匹配的图标。")
            else -> LazyVerticalGrid(
                GridCells.Adaptive(72.dp), Modifier.heightIn(max = 260.dp),
                horizontalArrangement = Arrangement.spacedBy(Sp.x8),
                verticalArrangement = Arrangement.spacedBy(Sp.x8),
            ) {
                items(
                    count = items.size,
                    key = { i -> "icon:${items[i].str("url") ?: i}" },
                    contentType = { "srv-icon" },
                ) { i ->
                    val e = items[i]
                    val url = e.str("url").orEmpty()
                    AsyncImage(
                        model = url, contentDescription = e.str("name"),
                        modifier = Modifier.size(64.dp).clickable { scope.launch { use(url) } },
                        contentScale = ContentScale.Fit,
                    )
                }
            }
        }
        Spacer(Modifier.height(Sp.x12))
        Dim3(if (builtin > 0) "内置图标源 $builtin 个(地址随构建走,不在这儿显示)"
             else "这个构建没有内置图标源。")
        sources.forEach { u ->
            Row(verticalAlignment = Alignment.CenterVertically) {
                Dim3(u, Modifier.weight(1f))
                LpButton("移除", {
                    scope.launch { saveSources(app, sources - u); load(true) }
                }, kind = BtnKind.Secondary)
            }
        }
        Spacer(Modifier.height(Sp.x8))
        LpField(newSrc, { newSrc = it }, "粘一个图标源的 JSON 地址", label = "添加网络源")
        Spacer(Modifier.height(Sp.x10))
        Row(horizontalArrangement = Arrangement.spacedBy(Sp.x10)) {
            LpButton("关闭", onClose, Modifier.weight(1f), BtnKind.Secondary)
            LpButton("添加源", {
                val u = newSrc.trim()
                if (!u.startsWith("http")) {
                    // 本地路径填进来的话核心层那趟 GET 只会报「不支持的协议」,
                    // 在这儿说清楚比让人去翻日志强
                    app.toast("网络源要以 http:// 或 https:// 开头", ToastKind.Error)
                } else {
                    busy = true
                    scope.launch {
                        saveSources(app, sources + u)
                        newSrc = ""
                        load(true)
                        busy = false
                    }
                }
            }, Modifier.weight(1f), loading = busy)
        }
    }
}

/** 整表送回去。核心层会顺手把缓存清掉,所以调用方紧跟着要重拉一次。 */
private suspend fun saveSources(app: xyz.linplayer.app.data.AppState, list: List<String>) {
    runCatching {
        app.call("prefs.setIconSources", args("sources" to jsonArrayOf(list)))
    }.onFailure { app.report(it) }
}

/**
 * SAF 给的是 `content://`,而核心层要的是一条**真路径**。复制到私有目录再交过去。
 *
 * 旧的不留:每换一次留一份的话,私有目录里会攒一堆图。
 */
private fun copyToCache(ctx: android.content.Context, uri: android.net.Uri): String? = runCatching {
    ctx.cacheDir.listFiles { f -> f.name.startsWith("srv-icon-") }?.forEach { it.delete() }
    val dst = java.io.File(ctx.cacheDir, "srv-icon-" + System.currentTimeMillis())
    ctx.contentResolver.openInputStream(uri)!!.use { i -> dst.outputStream().use { o -> i.copyTo(o) } }
    if (dst.length() == 0L) { dst.delete(); return null }
    dst.absolutePath
}.getOrNull()

/** 订阅分组的头:点一下折叠 / 展开,长按出分组菜单(检测这一组、删除整个订阅、插件声明的菜单)。 */
@Composable
private fun SourceGroupHeader(name: String, count: Int, open: Boolean, pluginId: String, group: String,
                              onToggle: () -> Unit, changed: () -> Unit) {
    val app = LocalApp.current
    val scope = rememberCoroutineScope()
    var menu by remember { mutableStateOf(false) }
    var pluginMenus by remember { mutableStateOf<List<kotlinx.serialization.json.JsonObject>>(emptyList()) }
    var askDelete by remember { mutableStateOf(false) }
    LaunchedEffect(menu) {
        if (menu && pluginMenus.isEmpty()) pluginMenus = runCatching { app.call("source.serverMenus", args("plugin_id" to pluginId)) }
            .getOrNull().arr().mapNotNull { it.obj() }
    }
    val latestToggle by rememberUpdatedState(onToggle)
    Box {
        Row(Modifier.fillMaxWidth().pointerInput(group) { detectTapGestures(onTap = { latestToggle() }, onLongPress = { menu = true }) }
            .padding(horizontal = Sp.x26, vertical = Sp.x12), verticalAlignment = Alignment.CenterVertically) {
            Body("${if (open) "▾" else "▸"}  $name($count)", Modifier.weight(1f), maxLines = 1)
        }
        LpFloatingMenu(menu, { menu = false }, MenuAnchor.CardStart) {
            LpFloatingMenuItem(LpIcons.refresh, "检测这一组的源") {
                menu = false
                scope.launch {
                    app.toast("正在检测…")
                    runCatching { app.call("source.checkAll", args("group" to group)) }.onSuccess { r ->
                        val all = r.arr().mapNotNull { it.obj() }
                        val bad = all.count { !it.bool("ok") }
                        app.toast(if (bad == 0) "${all.size} 个源都能用" else "${all.size} 个源里 $bad 个打不开,已标红")
                        changed()
                    }.onFailure { app.report(it) }
                }
            }
            pluginMenus.forEach { m ->
                LpFloatingMenuItem(LpIcons.sliders, m.str("title") ?: "") {
                    menu = false
                    scope.launch {
                        runCatching { app.call("source.runCommand", j("plugin_id" to pluginId, "command" to m.str("command"), "args" to mapOf("group" to group))) }
                            .onSuccess { app.toast("完成"); changed() }.onFailure { app.report(it) }
                    }
                }
            }
            LpFloatingMenuDivider()
            LpFloatingMenuItem(LpIcons.trash, "删除整个订阅", danger = true) { menu = false; askDelete = true }
        }
    }
    if (askDelete) LpDialog({ askDelete = false }, "删除「$name」?") {
        Body("这一组的源都会移除,收藏和观看记录保留。")
        Spacer(Modifier.height(Sp.x16))
        Row(horizontalArrangement = Arrangement.spacedBy(Sp.x10)) {
            LpButton("取消", { askDelete = false }, Modifier.weight(1f), BtnKind.Secondary)
            LpButton("删除", {
                askDelete = false
                scope.launch { runCatching { app.call("source.removeGroup", args("group" to group)) }.onSuccess { app.refreshSession(); changed() }.onFailure { app.report(it) } }
            }, Modifier.weight(1f), BtnKind.Danger)
        }
    }
}
