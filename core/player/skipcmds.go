package player

import (
	"context"

	"linplayer/core/bus"
	"linplayer/core/config"
	"linplayer/core/emby"
	"linplayer/core/segments"
)

/*
片头片尾的来源有三层,**优先级从高到低**:

	① 手动设定   —— 用户自己量的,压过一切
	② 服务端章节 —— 刮削过章节的库才有
	③ 第三方库   —— 前两层缺什么补什么(IntroDB / TheIntroDB / AniSkip)

为什么要第三层:用户 2026-09-06 —— 「很多 Emby 服务器没有数据」。
只靠章节的话,没刮章节的库上这个功能是**完全静默地不存在**的。
*/

// skipOwnerOf 仅通过 ItemForHistory 解析剧级存储键，不发起任何剧集 Provider 或外网 TMDB 请求。
func skipOwnerOf(ctx context.Context, s *emby.Session, itemID string, runtime float64) (key, owner string, it *emby.Item, effRuntime float64) {
	it, err := prefsClient.ItemForHistory(ctx, s, itemID)
	if err != nil || it == nil {
		return "", "", nil, runtime
	}
	effRuntime = runtime
	if effRuntime <= 0 && it.RuntimeSecs > 0 {
		effRuntime = it.RuntimeSecs
	}
	owner = it.ID
	if it.SeriesID != nil && *it.SeriesID != "" {
		owner = *it.SeriesID
	}
	return s.Server + "|" + owner, owner, it, effRuntime
}

// skipMetaOf 仅在需要联网查第三方片头片尾库时才组装外部 ID 与 TMDB 跨季折算，
// 保证 SkipUseOnline=false 及 setSkipRange/getSkipRange 零外网请求。
func skipMetaOf(ctx context.Context, s *emby.Session, it *emby.Item, owner string, runtime float64) segments.Meta {
	if it == nil {
		return segments.Meta{}
	}
	m := segments.Meta{RuntimeSecs: runtime}
	ids := it.ProviderIDs
	if it.SeriesID != nil && *it.SeriesID != "" {
		if seriesIDs := prefsClient.SeriesProviders(ctx, s, owner); len(seriesIDs) > 0 {
			ids = seriesIDs
		}
	} else {
		m.IsMovie = it.Type != "Episode"
	}
	if it.SeasonNo != nil {
		m.Season = int(*it.SeasonNo)
	}
	if it.EpisodeNo != nil {
		m.Episode = int(*it.EpisodeNo)
	}
	m.IMDb = emby.ProviderOf(ids, "Imdb")
	m.TMDb = emby.ProviderOf(ids, "Tmdb")
	m.TVDb = emby.ProviderOf(ids, "Tvdb")
	// 两种写法的库都见过,取到哪个算哪个
	if m.MAL = emby.ProviderOf(ids, "MyAnimeList"); m.MAL == "" {
		m.MAL = emby.ProviderOf(ids, "Mal")
	}
	// 动画/动漫优先查 AniSkip（日版精准片长匹配，避免 TheIntroDB 欧美剪辑时间轴整体偏移）
	if !m.IsMovie {
		m.PreferAnime = m.MAL != "" || emby.IsAnimeGenres(it.Genres) || prefsClient.SeriesIsAnime(ctx, s, owner)
	}
	// 长番全放在 S1 按绝对集号命名（如龙珠 Z S1E126）时：
	// - AbsEpisode 保留 126 供 AniSkip 使用
	// - Season / Episode 通过 TMDB 季结构折算为 S4E19 供 IntroDB / TheIntroDB 精准命中
	if !m.IsMovie && m.Episode > 0 {
		m.AbsEpisode = m.Episode
		if m.TMDb != "" && (s == nil || config.Current().APIEnabledFor(s.Server)) {
			m.Season, m.Episode = emby.ResolveTMDBSeasonEpisode(ctx, m.TMDb, m.Season, m.Episode)
		}
	}
	return m
}

// fillSkip 按三层优先级把 info 的 Intro / Outro 填满,返回数据出处与是否命中手动设定。
//
// ★ 开关归它一个人管,调用方不必再判:关着的那一段恒为 nil ——
// **手动填过的除外**。用户为这部剧专门填了时长,下一集却因为设置页的开关没开
// 而不出跳过键,那等于填了没用(用户 2026-09-18 把入口改成了「填时长」)。
func fillSkip(ctx context.Context, s *emby.Session, itemID string,
	runtime float64, info *emby.ChapterInfo, pf config.Prefs) (string, bool) {
	if !pf.SkipIntro {
		info.Intro = nil
	}
	if !pf.SkipOutro {
		info.Outro = nil
	}
	// 两个开关都关、也没有任何手动设定:一层都不查 —— 尤其是第三层,那是一次外网请求
	if !pf.SkipIntro && !pf.SkipOutro && len(pf.SkipOverrides) == 0 {
		return "", false
	}
	from := ""
	hasManual := false
	if info.Intro != nil || info.Outro != nil {
		from = "服务端章节"
	}

	key, owner, it, effRuntime := skipOwnerOf(ctx, s, itemID, runtime)
	if runtime <= 0 && effRuntime > 0 {
		runtime = effRuntime
	}
	if ov, ok := pf.SkipOverrides[key]; ok && key != "" {
		hasManual = true
		if ov.IntroEnd > ov.IntroStart {
			info.Intro = &emby.Range{Start: ov.IntroStart, End: ov.IntroEnd}
			from = "手动设定"
		}
		if ov.OutroLen > 0 && runtime > ov.OutroLen {
			end := runtime
			if ov.OutroTail > 0 && ov.OutroTail < ov.OutroLen {
				end = runtime - ov.OutroTail
			}
			info.Outro = &emby.Range{Start: runtime - ov.OutroLen, End: end}
			from = "手动设定"
		} else if ov.OutroEnd > ov.OutroStart {
			info.Outro = &emby.Range{Start: ov.OutroStart, End: ov.OutroEnd}
			from = "手动设定"
		}
	}

	need := (pf.SkipIntro && info.Intro == nil) || (pf.SkipOutro && info.Outro == nil)
	if !pf.SkipUseOnline || !need {
		return from, hasManual
	}
	meta := skipMetaOf(ctx, s, it, owner, runtime)
	r := segments.Lookup(ctx, meta)
	if r == nil {
		return from, hasManual
	}
	got := false
	if pf.SkipIntro && info.Intro == nil && r.Intro != nil {
		info.Intro = &emby.Range{Start: r.Intro.Start, End: r.Intro.End}
		got = true
	}
	if pf.SkipOutro && info.Outro == nil && r.Outro != nil {
		info.Outro = &emby.Range{Start: r.Outro.Start, End: r.Outro.End}
		got = true
	}
	if !got {
		return from, hasManual
	}
	if from == "" {
		return r.From, hasManual
	}
	return from + " + " + r.From, hasManual
}

func registerSkip() {
	/* setSkipRange 手动设定片头片尾。四个值全是 0 = 清掉这一条。

	   ★ 键由**核心层**算(按剧),不让调用方传:调用方手里只有当前这一集的 id,
	     让它自己拼键的话每个端拼法一变,同一部剧就会存出好几条。 */
	bus.Register("player.setSkipRange", func(ctx context.Context, seq int64, a map[string]any) (any, error) {
		id, _ := a["item_id"].(string)
		if id == "" {
			return nil, bus.NewErr(bus.EInvalid, "缺少 item_id")
		}
		sess, err := sessionFrom(a)
		if err != nil {
			return nil, err
		}
		num := func(k string) float64 { v, _ := a[k].(float64); return v }
		r := config.SkipRange{
			IntroStart: num("intro_start"), IntroEnd: num("intro_end"),
			OutroStart: num("outro_start"), OutroEnd: num("outro_end"),
			OutroLen: num("outro_len"), OutroTail: num("outro_tail"),
		}
		// ★ 拒而不是夹:悄悄夹紧的话用户看到「已保存」,实际存的是另一个值
		if r.IntroEnd < r.IntroStart || r.OutroEnd < r.OutroStart || r.OutroLen < 0 || r.OutroTail < 0 || (r.OutroLen > 0 && r.OutroTail >= r.OutroLen) {
			return nil, bus.NewErr(bus.EInvalid, "结束时间不能早于开始时间")
		}
		key, _, _, _ := skipOwnerOf(ctx, sess, id, 0)
		if key == "" {
			return nil, bus.NewErr(bus.EInternal, "取不到这一集所属的剧,先确认服务器连得上")
		}
		c := config.ReloadIfDiskExists()
		pf := c.PrefsOf()
		if pf.SkipOverrides == nil {
			pf.SkipOverrides = map[string]config.SkipRange{}
		}
		if r == (config.SkipRange{}) {
			delete(pf.SkipOverrides, key)
		} else {
			pf.SkipOverrides[key] = r
		}
		return map[string]any{"key": key, "range": r}, savePrefs(c, pf)
	})

	// getSkipRange 这部剧手动设过什么。设过才有,没设过回 null ——
	// 回一个全 0 的结构会让界面把「没设过」显示成「设成了 0」。
	bus.Register("player.getSkipRange", func(ctx context.Context, seq int64, a map[string]any) (any, error) {
		id, _ := a["item_id"].(string)
		if id == "" {
			return nil, bus.NewErr(bus.EInvalid, "缺少 item_id")
		}
		sess, err := sessionFrom(a)
		if err != nil {
			return nil, err
		}
		key, _, _, _ := skipOwnerOf(ctx, sess, id, 0)
		pf := config.ReloadIfDiskExists().PrefsOf()
		if ov, ok := pf.SkipOverrides[key]; ok {
			return map[string]any{"key": key, "range": ov}, nil
		}
		return map[string]any{"key": key, "range": nil}, nil
	})
}
