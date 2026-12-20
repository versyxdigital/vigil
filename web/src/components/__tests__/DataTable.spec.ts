import { describe, it, expect } from "vitest";
import { mount } from "@vue/test-utils";
import DataTable from "../DataTable.vue";

describe("DataTable", () => {
  const testProps = {
    type: "horizontal",
    nested: false,
    data: [
      {
        pid: 634,
        username: "root",
        name: "Xorg",
        mem: 71.37,
      },
      {
        pid: 1493,
        username: "pi",
        name: "node",
        mem: 63.8,
      },
    ],
  };

  const getWrapper = () =>
    mount(DataTable, {
      props: testProps,
      global: {
        stubs: ["FontAwesomeIcon"],
      },
    });

  it("renders properly", () => {
    const testSubject = getWrapper();

    expect(testSubject.exists()).toBeTruthy();
    expect(testSubject.props()).toEqual(testProps);

    expect(testSubject.html()).toContain(`Pid</th>`);
    expect(testSubject.html()).toContain(`Username</th>`);
    expect(testSubject.html()).toContain(`Name</th>`);
    expect(testSubject.html()).toContain(`Mem</th>`);

    const cells = testSubject.findAll("td");
    expect(cells.map((c) => c.text())).toEqual([
      "634",
      "root",
      "Xorg",
      "71.37 MiB",
      "1493",
      "pi",
      "node",
      "63.80 MiB",
    ]);

    expect(cells[0].classes()).toContain("mono");
    expect(cells[3].classes()).toContain("mono");
    expect(cells[1].classes()).not.toContain("mono");
    expect(cells[2].classes()).not.toContain("mono");
  });

  const names = (wrapper: ReturnType<typeof getWrapper>) =>
    wrapper.findAll("tbody tr").map((row) => row.findAll("td")[2].text());

  it("starts in the order asked for", () => {
    const wrapper = mount(DataTable, {
      props: { ...testProps, data: [...testProps.data].reverse(), sortKey: "mem", sortOrder: "desc" },
      global: { stubs: ["FontAwesomeIcon"] },
    });

    expect(names(wrapper)).toEqual(["Xorg", "node"]);
  });

  it("keeps the user's sort when new data arrives", async () => {
    const wrapper = getWrapper();

    // Pressing another column sorts by it (ascending for identifiers).
    await wrapper.findAll("th")[0].trigger("click");
    expect(names(wrapper)).toEqual(["Xorg", "node"]);

    // A live reading: the same processes and one more, by memory.
    await wrapper.setProps({
      data: [
        { pid: 2001, username: "chris", name: "chrome", mem: 900 },
        ...testProps.data,
      ],
    });
    expect(names(wrapper)).toEqual(["Xorg", "node", "chrome"]);
  });

  it("picks a consistent first direction on a new column and flips on repeat clicks", async () => {
    const wrapper = mount(DataTable, {
      props: {
        type: "horizontal",
        nested: false,
        sortKey: "mem",
        sortOrder: "desc",
        data: [
          { pid: 100, name: "zeta", mem: 500, cpu: 5 },
          { pid: 200, name: "alpha", mem: 100, cpu: 80 },
        ],
      },
      global: { stubs: ["FontAwesomeIcon"] },
    });
    const rowNames = () =>
      wrapper.findAll("tbody tr").map((row) => row.findAll("td")[1].text());

    // Starts sorted by mem descending.
    expect(rowNames()).toEqual(["zeta", "alpha"]);

    // Switching to cpu (a resource column) sorts largest first, rather than flipping to asc.
    await wrapper.findAll("th")[3].trigger("click");
    expect(rowNames()).toEqual(["alpha", "zeta"]);

    // Pressing cpu again flips to ascending.
    await wrapper.findAll("th")[3].trigger("click");
    expect(rowNames()).toEqual(["zeta", "alpha"]);

    // Switching to name starts ascending regardless of the previous direction.
    await wrapper.findAll("th")[1].trigger("click");
    expect(rowNames()).toEqual(["alpha", "zeta"]);
  });

  it("keeps cells aligned with headers across rows with optional or reordered keys", () => {
    const wrapper = mount(DataTable, {
      props: {
        type: "horizontal",
        nested: false,
        sortKey: "pid",
        sortOrder: "asc",
        data: [
          { pid: 1, name: "shell", read_bytes_per_sec: 10 },
          { name: "game", pid: 2, gpu: 42, read_bytes_per_sec: 20 },
        ],
      },
      global: { stubs: ["FontAwesomeIcon"] },
    });

    expect(wrapper.findAll("thead th").map((th) => th.text().trim())).toEqual([
      "Pid",
      "Name",
      "Read bytes per sec",
      "Gpu",
    ]);
    const rows = wrapper
      .findAll("tbody tr")
      .map((row) => row.findAll("td").map((td) => td.text()));
    expect(rows).toEqual([
      ["1", "shell", "10", ""],
      ["2", "game", "20", "42"],
    ]);
  });

  it("draws an empty list as a table with no rows", () => {
    const wrapper = mount(DataTable, {
      props: { ...testProps, data: [] },
      global: { stubs: ["FontAwesomeIcon"] },
    });

    expect(wrapper.find("table").exists()).toBe(true);
    expect(wrapper.findAll("th")).toHaveLength(0);
    expect(wrapper.findAll("td")).toHaveLength(0);
  });

  it("follows changes to the sortKey prop", async () => {
    const wrapper = mount(DataTable, {
      props: {
        type: "horizontal",
        nested: false,
        sortKey: "mem",
        sortOrder: "desc",
        data: [
          { pid: 100, name: "zeta", mem: 500, cpu: 5 },
          { pid: 200, name: "alpha", mem: 100, cpu: 80 },
        ],
      },
      global: { stubs: ["FontAwesomeIcon"] },
    });
    const rowNames = () =>
      wrapper.findAll("tbody tr").map((row) => row.findAll("td")[1].text());

    expect(rowNames()).toEqual(["zeta", "alpha"]);
    await wrapper.setProps({ sortKey: "cpu" });
    expect(rowNames()).toEqual(["alpha", "zeta"]);
  });

  it("falls back cleanly when a manually sorted optional column disappears", async () => {
    const wrapper = mount(DataTable, {
      props: {
        type: "horizontal",
        nested: false,
        sortKey: "mem",
        sortOrder: "desc",
        data: [
          { pid: 100, name: "zeta", mem: 500, gpu: 5 },
          { pid: 200, name: "alpha", mem: 100, gpu: 80 },
        ],
      },
      global: { stubs: ["FontAwesomeIcon"] },
    });
    const rowNames = () =>
      wrapper.findAll("tbody tr").map((row) => row.findAll("td")[1].text());

    await wrapper.findAll("th")[3].trigger("click");
    expect(rowNames()).toEqual(["alpha", "zeta"]);

    // GPU column disappears while sortKey stays "mem": table falls back to "mem".
    await wrapper.setProps({
      data: [
        { pid: 100, name: "zeta", mem: 500 },
        { pid: 200, name: "alpha", mem: 100 },
      ],
    });
    expect(rowNames()).toEqual(["zeta", "alpha"]);
  });
});
