//go:build windows

package interp

import (
	"strconv"
	"strings"
	"testing"
)

func TestSpecOf认得每一档且不回落(t *testing.T) {
	for _, l := range Levels() {
		if l.ID == "off" {
			continue
		}
		s, err := SpecOf(l.ID)
		if err != nil || s.Multi != l.Multi || (s.Algo != "mpv" && s.Height <= 0) {
			t.Errorf("%s → %+v, %v", l.ID, s, err)
		}
	}
	for _, bad := range []string{"", "off", "drba", "drba_5", "drba_x", "svp_2"} {
		if _, err := SpecOf(bad); err == nil {
			t.Errorf("%q 应当报错,不许回落到某一档", bad)
		}
	}
}

// 用户的数据目录可能带空格、逗号、冒号。mpv 的滤镜参数按 `:` `,` 切,
// 不做定长引用的话路径会被切成两半,滤镜创建失败。
func TestFilterString定长引用(t *testing.T) {
	p := `D:\新建 文件夹,1\a:b\linplayer-interp.vpy`
	got := FilterString(p, Spec{Algo: "rife", Multi: 2, Height: 900}, 3)
	want := "%" + strconv.Itoa(len(p)) + "%" + p
	if !strings.Contains(got, "file="+want+":") {
		t.Fatalf("路径没按字节数引用:%s", got)
	}
	ud := "algo=rife;x=2;gpu=3;h=900;be=dml"
	if !strings.HasSuffix(got, ":user-data=%"+strconv.Itoa(len(ud))+"%"+ud) {
		t.Fatalf("user-data 不对:%s", got)
	}
}

// TensorRT 的引擎只有 1080p / 720p 两档(interp.vpy 按源高度<=720 自动选 720p 引擎)。
// 桌面端高算力 N 卡下 TRT 各倍均放宽至 1080p，DirectML 则按桌面端实测档位上限走。
func TestTRT下高度贴着引擎档(t *testing.T) {
	for m, want := range map[int]int{2: 1080, 3: 1080, 4: 1080} {
		s, _ := SpecOf("rife_" + strconv.Itoa(m))
		s.Backend = "trt"
		if ud := s.UserData(0); !strings.Contains(ud, ";h="+strconv.Itoa(want)+";") {
			t.Errorf("rife %d 倍 TRT:%s,要 h=%d", m, ud, want)
		}
	}
	// DirectML 下 RIFE 2/3/4 倍分别为 1080/900/720
	for m, want := range map[int]int{2: 1080, 3: 900, 4: 720} {
		if s, _ := SpecOf("rife_" + strconv.Itoa(m)); !strings.Contains(s.UserData(0), ";h="+strconv.Itoa(want)+";") {
			t.Errorf("DirectML 下 RIFE %d 倍应当是 %d:%s", m, want, s.UserData(0))
		}
	}
}

func Test自定义目标帧率解析与校验(t *testing.T) {
	s, err := SpecOf("drba_fps120")
	if err != nil || s.Algo != "drba" || s.TargetFPS != 120 || s.Multi != 0 || s.Height != 900 {
		t.Fatalf("drba_fps120 解析错: %+v, err=%v", s, err)
	}
	if ud := s.UserData(0); ud != "algo=drba;tfps=120;gpu=0;h=900;be=dml" {
		t.Fatalf("drba_fps120 UserData 错: %s", ud)
	}
	s.Backend = "trt"
	if ud := s.UserData(0); ud != "algo=drba;tfps=120;gpu=0;h=1080;be=trt" {
		t.Fatalf("drba_fps120 TRT UserData 错: %s", ud)
	}
	s60, err := SpecOf("rife_fps60")
	if err != nil || s60.TargetFPS != 60 || s60.Height != 900 {
		t.Fatalf("rife_fps60 解析错: %+v, err=%v", s60, err)
	}
	if why := WhyNot(s, 23.976, 180); why != "" {
		t.Fatalf("120fps 在 180Hz 屏不该拦: %s", why)
	}
	if why := WhyNot(s, 23.976, 60); why == "" {
		t.Fatal("120fps 超过 60Hz 屏应当拦")
	}
	for _, bad := range []string{"drba_fps", "drba_fps20", "drba_fps400", "unknown_fps60", "drba_fpsabc"} {
		if _, err := SpecOf(bad); err == nil {
			t.Errorf("%q 应当报错", bad)
		}
	}
}

func TestParseNvidiaSMI(t *testing.T) {
	nv := parseNvidiaSMI("NVIDIA GeForce RTX 5060 Laptop GPU, 12.0, 610.62\r\n")
	if nv.Name != "NVIDIA GeForce RTX 5060 Laptop GPU" || nv.ComputeCap != "12.0" || nv.Driver != 610.62 {
		t.Fatalf("解析错:%+v", nv)
	}
	if parseNvidiaSMI("").Name != "" {
		t.Fatal("空输出(没 N 卡)应当解析成空")
	}
}

// 按架构选引擎资源;不支持的架构、太旧的驱动要说原因;没 N 卡什么都不说(A 卡界面上不提)。
func TestTRTOffer(t *testing.T) {
	arch, size, why := TRTOffer(Nvidia{Name: "RTX 5060", ComputeCap: "12.0", Driver: 610})
	if arch != "sm120" || size != trtDownloadSize() || why != "" {
		t.Fatalf("50 系选错:%q %d %q", arch, size, why)
	}
	if a, _, why := TRTOffer(Nvidia{Name: "GTX 1080", ComputeCap: "6.1", Driver: 610}); a != "" || why == "" {
		t.Fatal("Pascal 不该给,要说原因")
	}
	if a, _, why := TRTOffer(Nvidia{Name: "RTX 3060", ComputeCap: "8.6", Driver: 560}); a != "" || !strings.Contains(why, "驱动") {
		t.Fatalf("旧驱动要拦:%q", why)
	}
	if a, _, why := TRTOffer(Nvidia{}); a != "" || why != "" {
		t.Fatal("没 N 卡应当什么都不说")
	}
}

func TestFrayxel档位解析与参数(t *testing.T) {
	for _, id := range []string{"fxfg_2", "fxfg_3", "fxfg_4", "fxfgb_2", "fxfgb_3", "fxfgb_4", "fxfgp_2", "fxfgp_3", "fxfgp_4"} {
		s, err := SpecOf(id)
		if err != nil {
			t.Fatalf("%s 应合法: %v", id, err)
		}
		if s.Height != 1080 {
			t.Errorf("%s 高度应为 1080, 实得 %d", id, s.Height)
		}
		ud := s.UserData(1)
		if !strings.HasSuffix(ud, ";be=d3d11") {
			t.Errorf("%s UserData 应强制 be=d3d11, 实得 %s", id, ud)
		}
		if why := WhyNot(s, 23.976, 180); why != "" {
			t.Errorf("%s 在 180Hz 屏不该拦: %s", id, why)
		}
	}
	for _, bad := range []string{"fxfg_fps60", "fxfgb_fps90", "fxfgp_fps120"} {
		if _, err := SpecOf(bad); err == nil {
			t.Errorf("%q 应当报错（Frayxel 仅支持整数倍）", bad)
		}
	}
}
