package main

import (
	"path/filepath"
	"testing"
)

// 取链顺序要按成功率自动重排：成功率高的排前面，没试过的居中，试过失败的沉底。
// 手动 Rank 只作为同分时的次序，不再是唯一判据。
func TestLxScoreOrdersBySuccessRate(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "lx")
	st, err := OpenLXStore(dir)
	if err != nil {
		t.Fatalf("OpenLXStore: %v", err)
	}
	a, err := st.Add("A 脚本", []byte("// script a\n"), lxScriptMeta{Name: "A源"}, lxTestSources())
	if err != nil {
		t.Fatalf("Add A: %v", err)
	}
	b, err := st.Add("B 脚本", []byte("// script b\n"), lxScriptMeta{Name: "B源"}, lxTestSources())
	if err != nil {
		t.Fatalf("Add B: %v", err)
	}
	c, err := st.Add("C 脚本", []byte("// script c\n"), lxScriptMeta{Name: "C源"}, lxTestSources())
	if err != nil {
		t.Fatalf("Add C: %v", err)
	}
	for _, id := range []string{a.ID, b.ID, c.ID} {
		if _, err := st.SetEnabled(id, "tx", true); err != nil {
			t.Fatalf("SetEnabled %s: %v", id, err)
		}
	}

	// A 连挂两次、B 连成三次、C 从没试过（Laplace 平滑后落在 0.5）。
	st.RecordResult(a.ID, "tx", false)
	st.RecordResult(a.ID, "tx", false)
	for i := 0; i < 3; i++ {
		st.RecordResult(b.ID, "tx", true)
	}

	list := st.EnabledList("tx")
	if len(list) != 3 {
		t.Fatalf("启用列表长度不对: %d", len(list))
	}
	if list[0].ID != b.ID || list[1].ID != c.ID || list[2].ID != a.ID {
		t.Fatalf("顺序应为 B(成功率高) > C(未试过) > A(连挂)，实际 %s/%s/%s",
			list[0].Name, list[1].Name, list[2].Name)
	}
	if got := list[0].Stats["tx"]; got.OK != 3 || got.Fail != 0 {
		t.Fatalf("B 的战绩不对: %+v", got)
	}

	// 战绩要落盘：重启后顺序还得是同一个，不能回到手动顺序。
	st2, err := OpenLXStore(dir)
	if err != nil {
		t.Fatalf("重开 LXStore: %v", err)
	}
	again := st2.EnabledList("tx")
	if again[0].ID != b.ID || again[2].ID != a.ID {
		t.Fatalf("战绩没持久化，重开后顺序变成 %s/%s/%s", again[0].Name, again[1].Name, again[2].Name)
	}
}

// 手动拖动排序等于用户明确表态：清掉该源战绩，否则成功率高的脚本会立刻把
// 刚拖到下面的脚本顶回去，看着像「拖动没生效」。
func TestLxManualOrderClearsStats(t *testing.T) {
	st, err := OpenLXStore(filepath.Join(t.TempDir(), "lx"))
	if err != nil {
		t.Fatalf("OpenLXStore: %v", err)
	}
	a, _ := st.Add("A 脚本", []byte("// script a\n"), lxScriptMeta{Name: "A源"}, lxTestSources())
	b, _ := st.Add("B 脚本", []byte("// script b\n"), lxScriptMeta{Name: "B源"}, lxTestSources())
	for _, id := range []string{a.ID, b.ID} {
		if _, err := st.SetEnabled(id, "tx", true); err != nil {
			t.Fatalf("SetEnabled %s: %v", id, err)
		}
	}
	for i := 0; i < 5; i++ {
		st.RecordResult(b.ID, "tx", true)
	}
	if list := st.EnabledList("tx"); list[0].ID != b.ID {
		t.Fatalf("前置条件不成立：B 应该因成功率排第一，实际 %s", list[0].Name)
	}

	list, err := st.SetOrder("tx", []string{a.ID, b.ID})
	if err != nil {
		t.Fatalf("SetOrder: %v", err)
	}
	if len(list) != 2 || list[0].ID != a.ID || list[1].ID != b.ID {
		t.Fatalf("手动顺序没生效: %s/%s", list[0].Name, list[1].Name)
	}
	for _, e := range list {
		if got := e.Stats["tx"]; got.OK != 0 || got.Fail != 0 {
			t.Fatalf("手动排序后 %s 的战绩应清零，实际 %+v", e.Name, got)
		}
	}
}

// lxRate 的平滑行为：样本越多越可信，1/1 不能压过 76/80。
func TestLxRateSmoothing(t *testing.T) {
	fresh := lxRate(lxStat{})
	oneOK := lxRate(lxStat{OK: 1})
	mostlyOK := lxRate(lxStat{OK: 76, Fail: 4})
	bad := lxRate(lxStat{OK: 0, Fail: 4})
	if !(oneOK > fresh && fresh > bad) {
		t.Fatalf("未试过的新脚本应落在中间：1/1=%.3f 新=%.3f 0/4=%.3f", oneOK, fresh, bad)
	}
	if !(mostlyOK > oneOK) {
		t.Fatalf("样本多的高成功率脚本应更靠前：76/80=%.3f 1/1=%.3f", mostlyOK, oneOK)
	}
}
