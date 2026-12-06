"use strict";

(function startReport() {
  const SigmaNamespace = window.Sigma;
  const Renderer = SigmaNamespace.Sigma;
  const { extremityArrow, pathLine, pathLoop } = SigmaNamespace.rendering;
  const { DirectedGraph } = window.graphology;
  const library = window.graphologyLibrary;

  const PALETTE_SIZE = 8;
  const LOUVAIN_SEED = 20240611;
  const ALWAYS_LABELLED_PACKAGES = 15;
  /** Past this many highlighted neighbours, their labels avoid each other instead of all showing. */
  const CROWDED_FOCUS = 20;
  const THEME_STORAGE_KEY = "rusty-bob-report-theme";

  const KIND_LABELS = {
    import: "import",
    from_import: "from import",
    require: "require",
    dynamic_import: "dynamic import",
    reference: "reference",
    use: "use",
    re_export: "re-export",
    module_declaration: "mod",
    type_usage: "type",
  };

  const reportData = JSON.parse(document.getElementById("report-data").textContent);

  const elements = {
    statistics: document.getElementById("statistics"),
    tabs: Array.from(document.querySelectorAll(".tab")),
    search: document.getElementById("search"),
    searchOptions: document.getElementById("search-options"),
    themeToggle: document.getElementById("theme-toggle"),
    notice: document.getElementById("notice"),
    legendControls: document.getElementById("legend-controls"),
    legendItems: document.getElementById("legend-items"),
    zoomIn: document.getElementById("zoom-in"),
    zoomOut: document.getElementById("zoom-out"),
    zoomFit: document.getElementById("zoom-fit"),
    animateLayout: document.getElementById("animate-layout"),
    panel: document.getElementById("panel"),
    panelTitle: document.getElementById("panel-title"),
    panelPath: document.getElementById("panel-path"),
    panelBadges: document.getElementById("panel-badges"),
    panelBody: document.getElementById("panel-body"),
    panelClose: document.getElementById("panel-close"),
  };

  // ---------------------------------------------------------------- helpers

  function baseName(path) {
    const index = path.lastIndexOf("/");
    return index === -1 ? path : path.slice(index + 1);
  }

  /** Names too common to identify a file alone: shown with their directory. */
  const GENERIC_FILE_NAME = /^(mod\.rs|lib\.rs|main\.rs|__init__\.py|__main__\.py|index\.[cm]?[jt]sx?|package-info\.java)$/;

  function fileLabel(path) {
    const name = baseName(path);
    if (!GENERIC_FILE_NAME.test(name)) return name;
    const directory = baseName(parentDirectory(path));
    return directory ? `${directory}/${name}` : name;
  }

  function parentDirectory(path) {
    const index = path.lastIndexOf("/");
    return index === -1 ? "" : path.slice(0, index);
  }

  function formatCount(count, singular, pluralForm) {
    const word = count === 1 ? singular : pluralForm || `${singular}s`;
    return `${count.toLocaleString("en")} ${word}`;
  }

  /** Mulberry32: a small seeded generator, so community colours are stable between opens. */
  function seededRandom(seed) {
    let state = seed >>> 0;
    return function next() {
      state = (state + 0x6d2b79f5) >>> 0;
      let value = state;
      value = Math.imul(value ^ (value >>> 15), value | 1);
      value ^= value + Math.imul(value ^ (value >>> 7), value | 61);
      return ((value ^ (value >>> 14)) >>> 0) / 4294967296;
    };
  }

  function createElement(tag, className, text) {
    const element = document.createElement(tag);
    if (className) element.className = className;
    if (text !== undefined) element.textContent = text;
    return element;
  }

  function createSwatch(slot, extraClass) {
    const swatch = createElement("span", `legend-swatch${extraClass ? ` ${extraClass}` : ""}`);
    swatch.style.background = slot === "package" ? "var(--graph-package)" : `var(--series-${slot === 0 ? "other" : slot})`;
    return swatch;
  }

  /**
   * Groups paths by directory, as deep under their longest common directory as
   * the palette allows: the deepest level giving at most eight groups, so a
   * repository whose files all live under `src/` is split by module.
   */
  function directoryGroups(paths) {
    const directories = paths.map((path) => parentDirectory(path).split("/").filter(Boolean));
    let common = directories.length > 0 ? directories[0].slice() : [];
    for (const segments of directories) {
      let length = 0;
      while (length < common.length && length < segments.length && common[length] === segments[length]) length += 1;
      common = common.slice(0, length);
    }
    const deepest = Math.max(0, ...directories.map((segments) => segments.length - common.length));
    const groupAt = (segments, depth) => {
      const kept = segments.slice(0, common.length + depth);
      return kept.length > 0 ? `${kept.join("/")}/` : "./";
    };
    let chosenDepth = Math.min(1, deepest);
    for (let depth = 2; depth <= deepest; depth += 1) {
      const count = new Set(directories.map((segments) => groupAt(segments, depth))).size;
      if (count > PALETTE_SIZE) break;
      chosenDepth = depth;
    }
    return new Map(paths.map((path, index) => [path, groupAt(directories[index], chosenDepth)]));
  }

  /**
   * Gives the largest groups the categorical slots 1 to 8, in order, and folds
   * the rest into slot 0 ("other"). Returns the slot of every group and the legend rows.
   */
  function assignSlots(groupOfNode) {
    const counts = new Map();
    for (const group of groupOfNode.values()) counts.set(group, (counts.get(group) || 0) + 1);
    const ranked = Array.from(counts, ([name, count]) => ({ name, count })).sort(
      (first, second) => second.count - first.count || String(first.name).localeCompare(String(second.name)),
    );
    const slotOfGroup = new Map();
    const legend = [];
    let otherGroups = 0;
    let otherCount = 0;
    ranked.forEach((group, index) => {
      if (index < PALETTE_SIZE) {
        slotOfGroup.set(group.name, index + 1);
        legend.push({ name: group.name, count: group.count, slot: index + 1 });
      } else {
        slotOfGroup.set(group.name, 0);
        otherGroups += 1;
        otherCount += group.count;
      }
    });
    if (otherGroups > 0) legend.push({ name: `${formatCount(otherGroups, "other group")}`, count: otherCount, slot: 0 });
    return { slotOfGroup, legend, groupCount: ranked.length };
  }

  // ---------------------------------------------------------------- theme

  function readTokens() {
    const style = getComputedStyle(document.documentElement);
    const read = (name) => style.getPropertyValue(name).trim();
    const series = [read("--series-other")];
    for (let slot = 1; slot <= PALETTE_SIZE; slot += 1) series.push(read(`--series-${slot}`));
    return {
      node: read("--graph-node"),
      nodeDimmed: read("--graph-node-dimmed"),
      package: read("--graph-package"),
      edge: read("--graph-edge"),
      edgeDimmed: read("--graph-edge-dimmed"),
      label: read("--graph-label"),
      outgoing: read("--graph-outgoing"),
      incoming: read("--graph-incoming"),
      critical: read("--graph-critical"),
      backdrop: read("--surface"),
      series,
    };
  }

  let tokens = readTokens();

  function storedTheme() {
    try {
      return localStorage.getItem(THEME_STORAGE_KEY);
    } catch (error) {
      return null;
    }
  }

  function storeTheme(theme) {
    try {
      localStorage.setItem(THEME_STORAGE_KEY, theme);
    } catch (error) {
      // Storage can be unavailable (private windows, file:// restrictions); the toggle still works.
    }
  }

  const darkQuery = window.matchMedia("(prefers-color-scheme: dark)");

  function effectiveTheme() {
    return document.documentElement.dataset.theme || (darkQuery.matches ? "dark" : "light");
  }

  function onThemeChanged() {
    tokens = readTokens();
    // Only the visible renderer: a hidden one has no size, and showView refreshes it.
    if (activeView.renderer) activeView.renderer.refresh({ skipIndexation: true });
  }

  const savedTheme = storedTheme();
  if (savedTheme === "light" || savedTheme === "dark") {
    document.documentElement.dataset.theme = savedTheme;
    tokens = readTokens();
  }

  elements.themeToggle.addEventListener("click", () => {
    const next = effectiveTheme() === "dark" ? "light" : "dark";
    document.documentElement.dataset.theme = next;
    storeTheme(next);
    onThemeChanged();
  });
  darkQuery.addEventListener("change", onThemeChanged);

  // ---------------------------------------------------------------- graphs

  /**
   * Refines the seeded starting positions with ForceAtlas2 before the first
   * render. ForceAtlas2 uses no randomness, so every open shows the same layout.
   */
  function settleLayout(graph) {
    if (graph.order < 3) return;
    const iterations = graph.order > 3000 ? 120 : graph.order > 1000 ? 250 : 500;
    library.layoutForceAtlas2.assign(graph, {
      iterations,
      settings: library.layoutForceAtlas2.inferSettings(graph),
    });
  }

  function buildInternalGraph(data) {
    const graph = new DirectedGraph();
    const names = data.nodes.map((node) => node.name);
    data.nodes.forEach((node) => {
      graph.addNode(node.name, {
        x: node.position.x,
        y: node.position.y,
        label: fileLabel(node.name),
        path: node.name,
        tightlyCoupled: node.tightly_coupled,
      });
    });
    data.edges.forEach((edge) => {
      graph.addDirectedEdge(names[edge.source], names[edge.target], { kind: edge.kind, size: 1.2 });
    });

    graph.forEachNode((node) => {
      graph.setNodeAttribute(node, "size", Math.min(5 + 1.8 * Math.sqrt(graph.inDegree(node)), 18));
    });
    graph.forEachEdge((edge, attributes, source, target, sourceAttributes, targetAttributes) => {
      graph.setEdgeAttribute(edge, "coupled", sourceAttributes.tightlyCoupled && targetAttributes.tightlyCoupled);
    });

    // Directory groups.
    const directoryOfNode = directoryGroups(names);
    const directories = assignSlots(directoryOfNode);
    graph.forEachNode((node) => {
      const group = directoryOfNode.get(node);
      graph.mergeNodeAttributes(node, { directory: group, directorySlot: directories.slotOfGroup.get(group) });
    });

    // Louvain communities, named after their most common directory.
    let communityOfNode = new Map();
    try {
      const communities = library.communitiesLouvain(graph, { rng: seededRandom(LOUVAIN_SEED) });
      communityOfNode = new Map(Object.entries(communities));
    } catch (error) {
      communityOfNode = new Map(names.map((name) => [name, directoryOfNode.get(name)]));
    }
    const membersOfCommunity = new Map();
    for (const [node, community] of communityOfNode) {
      if (!membersOfCommunity.has(community)) membersOfCommunity.set(community, []);
      membersOfCommunity.get(community).push(node);
    }
    const nameOfCommunity = new Map();
    const usedNames = new Map();
    const orderedCommunities = Array.from(membersOfCommunity).sort((first, second) => second[1].length - first[1].length);
    for (const [community, members] of orderedCommunities) {
      const counts = new Map();
      for (const member of members) {
        const directory = parentDirectory(member);
        const label = directory ? `${directory}/` : "./";
        counts.set(label, (counts.get(label) || 0) + 1);
      }
      const [mostCommon] = Array.from(counts).sort(
        (first, second) => second[1] - first[1] || first[0].localeCompare(second[0]),
      )[0];
      const occurrences = (usedNames.get(mostCommon) || 0) + 1;
      usedNames.set(mostCommon, occurrences);
      nameOfCommunity.set(community, occurrences === 1 ? mostCommon : `${mostCommon} · ${occurrences}`);
    }
    const communityGroups = new Map(names.map((name) => [name, nameOfCommunity.get(communityOfNode.get(name))]));
    const communities = assignSlots(communityGroups);
    graph.forEachNode((node) => {
      const group = communityGroups.get(node);
      graph.mergeNodeAttributes(node, { community: group, communitySlot: communities.slotOfGroup.get(group) });
    });

    settleLayout(graph);
    return { graph, directories, communities };
  }

  function buildExternalGraph(data) {
    const graph = new DirectedGraph();
    const keys = data.nodes.map((node) => `${node.kind}:${node.name}`);
    data.nodes.forEach((node, index) => {
      graph.addNode(keys[index], {
        x: node.position.x,
        y: node.position.y,
        label: node.kind === "package" ? node.name : fileLabel(node.name),
        path: node.name,
        kind: node.kind,
      });
    });
    data.edges.forEach((edge) => {
      graph.addDirectedEdge(keys[edge.source], keys[edge.target], {
        importCount: edge.import_count,
        size: Math.min(0.8 + 0.6 * Math.log2(edge.import_count), 3),
      });
    });

    const packages = graph.filterNodes((node, attributes) => attributes.kind === "package");
    const files = graph.filterNodes((node, attributes) => attributes.kind === "file");
    packages.forEach((node) => {
      graph.setNodeAttribute(node, "size", Math.min(5 + 1.4 * Math.sqrt(graph.inDegree(node)), 16));
    });
    files.forEach((node) => graph.setNodeAttribute(node, "size", 3.5));
    packages
      .slice()
      .sort((first, second) => graph.inDegree(second) - graph.inDegree(first) || first.localeCompare(second))
      .slice(0, ALWAYS_LABELLED_PACKAGES)
      .forEach((node) => graph.setNodeAttribute(node, "alwaysLabel", true));

    const directoryOfNode = directoryGroups(files.map((node) => graph.getNodeAttribute(node, "path")));
    const directories = assignSlots(directoryOfNode);
    files.forEach((node) => {
      const group = directoryOfNode.get(graph.getNodeAttribute(node, "path"));
      graph.mergeNodeAttributes(node, { directory: group, directorySlot: directories.slotOfGroup.get(group) });
    });

    settleLayout(graph);
    return { graph, directories, packageCount: packages.length, fileCount: files.length };
  }

  // ---------------------------------------------------------------- views

  function nodeLabelVisibility(attributes, state, graphState) {
    if (state.isHovered || state.isSelected) return "visible";
    if (graphState.hasFocus) {
      if (!state.isFocused) return "hidden";
      return graphState.crowdedFocus ? "auto" : "visible";
    }
    if (graphState.highlightCoupled) return attributes.tightlyCoupled ? "auto" : "hidden";
    return attributes.alwaysLabel ? "visible" : "auto";
  }

  function nodeDepth(attributes, state, graphState) {
    if (state.isHovered || state.isSelected) return "topNodes";
    if (graphState.hasFocus && state.isFocused) return "topNodes";
    if (graphState.highlightCoupled && attributes.tightlyCoupled) return "topNodes";
    return "nodes";
  }

  function edgeColor(attributes, state, graphState) {
    if (graphState.hasFocus) {
      if (state.focusDirection === "outgoing") return tokens.outgoing;
      if (state.focusDirection === "incoming") return tokens.incoming;
      return tokens.edgeDimmed;
    }
    if (graphState.highlightCoupled) return attributes.coupled ? tokens.critical : tokens.edgeDimmed;
    return tokens.edge;
  }

  function createRendererOptions(view) {
    return {
      primitives: {
        edges: {
          paths: [pathLine(), pathLoop()],
          extremities: [extremityArrow()],
        },
      },
      customNodeState: { isFocused: false, isSelected: false },
      customEdgeState: { focusDirection: "none" },
      customGraphState: { hasFocus: false, crowdedFocus: false, highlightCoupled: false },
      settings: {
        itemSizesReference: "screen",
        enableNodeDrag: true,
        enableCameraRotation: false,
        enableCameraMouseRotation: false,
        labelRenderedSizeThreshold: 5,
        labelDensity: 0.7,
        labelGridCellSize: 140,
        minCameraRatio: 0.01,
        maxCameraRatio: 8,
        minEdgeThickness: 0.8,
        stagePadding: 48,
        hideEdgesOnMove: view.graph.size > 30000,
        // The other tab's container is hidden (zero-sized) while its layout may still update the graph.
        allowInvalidContainer: true,
      },
      styles: {
        nodes: {
          x: { attribute: "x" },
          y: { attribute: "y" },
          size: (attributes, state) => (state.isHovered || state.isSelected ? attributes.size * 1.4 + 1 : attributes.size),
          color: (attributes, state, graphState) => view.nodeColor(attributes, state, graphState),
          label: { attribute: "label" },
          labelColor: () => tokens.label,
          labelSize: (attributes, state) => (state.isHovered || state.isSelected ? 13 : 12),
          labelVisibility: nodeLabelVisibility,
          depth: nodeDepth,
          backdropVisibility: (attributes, state) => (state.isHovered ? "visible" : "hidden"),
          backdropColor: () => tokens.backdrop,
          backdropShadowColor: "rgba(0, 0, 0, 0.35)",
          backdropShadowBlur: 10,
          backdropPadding: 5,
          cursor: "pointer",
        },
        edges: {
          color: edgeColor,
          size: (attributes, state) => (state.focusDirection === "none" ? attributes.size : attributes.size + 0.8),
          head: view.directed ? "arrow" : "none",
          depth: (attributes, state) => (state.focusDirection === "none" ? "edges" : "topEdges"),
        },
      },
    };
  }

  function createView(name, container, built, definition) {
    const view = {
      name,
      container,
      graph: built.graph,
      renderer: null,
      layout: null,
      selectedNode: null,
      hoveredNode: null,
      focusedNodes: [],
      focusedEdges: [],
      ...definition,
    };
    view.searchIndex = new Map();
    view.graph.forEachNode((node, attributes) => {
      view.searchIndex.set(view.searchValue(node, attributes), node);
    });
    return view;
  }

  function mountRenderer(view) {
    if (view.renderer || view.graph.order === 0) return;
    const renderer = new Renderer(view.graph, view.container, createRendererOptions(view));
    view.renderer = renderer;

    renderer.on("enterNode", ({ node }) => {
      view.hoveredNode = node;
      applyFocus(view);
    });
    renderer.on("leaveNode", () => {
      view.hoveredNode = null;
      applyFocus(view);
    });
    renderer.on("clickNode", ({ node }) => selectNode(view, node, { fly: false }));
    renderer.on("clickStage", () => selectNode(view, null));
    renderer.on("nodeDragStart", ({ node }) => view.graph.setNodeAttribute(node, "fixed", true));
    renderer.on("nodeDragEnd", ({ node }) => view.graph.removeNodeAttribute(node, "fixed"));
  }

  function applyFocus(view) {
    const renderer = view.renderer;
    if (!renderer) return;
    if (view.focusedNodes.length > 0) renderer.setNodesState(view.focusedNodes, { isFocused: false });
    if (view.focusedEdges.length > 0) renderer.setEdgesState(view.focusedEdges, { focusDirection: "none" });
    view.focusedNodes = [];
    view.focusedEdges = [];

    const focusNode = view.hoveredNode !== null ? view.hoveredNode : view.selectedNode;
    if (focusNode !== null && view.graph.hasNode(focusNode)) {
      view.focusedNodes = [focusNode, ...view.graph.neighbors(focusNode)];
      renderer.setNodesState(view.focusedNodes, { isFocused: true });
      view.graph.forEachInEdge(focusNode, (edge) => {
        renderer.setEdgeState(edge, { focusDirection: "incoming" });
        view.focusedEdges.push(edge);
      });
      view.graph.forEachOutEdge(focusNode, (edge) => {
        renderer.setEdgeState(edge, { focusDirection: "outgoing" });
        view.focusedEdges.push(edge);
      });
    }
    renderer.setGraphState({ hasFocus: focusNode !== null, crowdedFocus: view.focusedNodes.length > CROWDED_FOCUS });
    renderer.refresh({ skipIndexation: true });
  }

  function selectNode(view, node, options = {}) {
    const renderer = view.renderer;
    if (renderer && view.selectedNode !== null && view.graph.hasNode(view.selectedNode)) {
      renderer.setNodeState(view.selectedNode, { isSelected: false });
    }
    view.selectedNode = node;
    if (renderer && node !== null) renderer.setNodeState(node, { isSelected: true });
    applyFocus(view);
    renderPanel(view);
    if (node !== null && options.fly !== false) flyTo(view, node);
  }

  function flyTo(view, node) {
    const renderer = view.renderer;
    if (!renderer) return;
    const display = renderer.getNodeDisplayData(node);
    if (!display) return;
    const camera = renderer.getCamera();
    camera.animate({ x: display.x, y: display.y, ratio: Math.min(camera.ratio, 0.4) }, { duration: 450 });
  }

  // ---------------------------------------------------------------- internal view

  const internalBuilt = buildInternalGraph(reportData.internal);
  const internalState = { colorBy: "community", highlightCoupled: false };
  const coupledCount = internalBuilt.graph.filterNodes((node, attributes) => attributes.tightlyCoupled).length;

  const internalView = createView("internal", document.getElementById("view-internal"), internalBuilt, {
    directed: true,
    emptyMessage: ["No internal dependencies", "No file of this tree imports another file of it."],
    searchValue: (node, attributes) => attributes.path,
    searchLabel: () => null,
    nodeColor(attributes, state, graphState) {
      if (graphState.highlightCoupled && !graphState.hasFocus) {
        return attributes.tightlyCoupled ? tokens.critical : tokens.nodeDimmed;
      }
      if (graphState.hasFocus && !state.isFocused) return tokens.nodeDimmed;
      const slot = internalState.colorBy === "community" ? attributes.communitySlot : attributes.directorySlot;
      return tokens.series[slot];
    },
    statistics() {
      const graph = internalBuilt.graph;
      return [
        formatCount(graph.order, "file"),
        formatCount(graph.size, "dependency", "dependencies"),
        `${coupledCount.toLocaleString("en")} tightly coupled`,
        formatCount(internalBuilt.communities.groupCount, "community", "communities"),
      ].join(" · ");
    },
    renderLegend() {
      const colorBy = createElement("div");
      colorBy.append(createElement("span", "control-label", "Colour by"));
      const segmented = createElement("div", "segmented");
      segmented.setAttribute("role", "group");
      segmented.setAttribute("aria-label", "Colour by");
      for (const [value, label] of [
        ["community", "Community"],
        ["directory", "Directory"],
      ]) {
        const button = createElement("button", "", label);
        button.type = "button";
        button.setAttribute("aria-pressed", String(internalState.colorBy === value));
        button.addEventListener("click", () => {
          internalState.colorBy = value;
          renderLegend();
          if (internalView.renderer) internalView.renderer.refresh({ skipIndexation: true });
          renderPanel(internalView);
        });
        segmented.append(button);
      }
      colorBy.append(segmented);

      const toggle = createElement("label", "switch");
      toggle.append(createElement("span", "", `Tightly coupled only (${coupledCount.toLocaleString("en")})`));
      const checkbox = createElement("input");
      checkbox.type = "checkbox";
      checkbox.checked = internalState.highlightCoupled;
      checkbox.disabled = coupledCount === 0;
      checkbox.addEventListener("change", () => {
        internalState.highlightCoupled = checkbox.checked;
        if (internalView.renderer) {
          internalView.renderer.setGraphState({ highlightCoupled: checkbox.checked });
          internalView.renderer.refresh({ skipIndexation: true });
        }
        renderLegend();
      });
      toggle.append(checkbox);
      elements.legendControls.append(colorBy, toggle);

      if (internalState.highlightCoupled) {
        appendLegendRow({ swatch: createSwatchFromColor("var(--graph-critical)"), name: "Tightly coupled", count: coupledCount });
        appendLegendRow({
          swatch: createSwatchFromColor("var(--graph-node-dimmed)"),
          name: "Other files",
          count: internalBuilt.graph.order - coupledCount,
        });
        appendLegendNote("Files in a dependency cycle with at least one other file.");
        return;
      }
      const groups = internalState.colorBy === "community" ? internalBuilt.communities : internalBuilt.directories;
      for (const row of groups.legend) appendLegendRow({ swatch: createSwatch(row.slot), name: row.name, count: row.count });
      appendLegendNote(
        internalState.colorBy === "community"
          ? "Communities group files that import each other more than the rest (Louvain), named after their most common directory. Size: files importing it."
          : "Size: files importing it.",
      );
    },
    describe(node) {
      const graph = internalBuilt.graph;
      const attributes = graph.getNodeAttributes(node);
      const groupName = internalState.colorBy === "community" ? attributes.community : attributes.directory;
      const groupSlot = internalState.colorBy === "community" ? attributes.communitySlot : attributes.directorySlot;
      const badges = [{ swatch: groupSlot, text: groupName }];
      if (attributes.tightlyCoupled) badges.push({ critical: true, text: "Tightly coupled" });
      const describeEdge = (edge, other) => ({
        node: other,
        name: graph.getNodeAttribute(other, "path"),
        detail: KIND_LABELS[graph.getEdgeAttribute(edge, "kind")] || graph.getEdgeAttribute(edge, "kind"),
      });
      const imports = graph.mapOutEdges(node, (edge, edgeAttributes, source, target) => describeEdge(edge, target));
      const dependents = graph.mapInEdges(node, (edge, edgeAttributes, source) => describeEdge(edge, source));
      return {
        title: attributes.label,
        path: attributes.path,
        badges,
        sections: [
          { title: `Imports · ${imports.length}`, mark: "var(--graph-outgoing)", items: imports, empty: "Imports no file of the tree." },
          { title: `Imported by · ${dependents.length}`, mark: "var(--graph-incoming)", items: dependents, empty: "No file of the tree imports it." },
        ],
      };
    },
  });

  // ---------------------------------------------------------------- external view

  const externalBuilt = buildExternalGraph(reportData.external);
  const externalImportCount = reportData.external.edges.reduce((total, edge) => total + edge.import_count, 0);

  const externalView = createView("external", document.getElementById("view-external"), externalBuilt, {
    directed: false,
    emptyMessage: ["No external packages", "No file of this tree imports a package from outside it."],
    searchValue: (node, attributes) => attributes.path,
    searchLabel: (node, attributes) => (attributes.kind === "package" ? "package" : null),
    nodeColor(attributes, state, graphState) {
      if (graphState.hasFocus && !state.isFocused) return tokens.nodeDimmed;
      if (attributes.kind === "package") return tokens.package;
      return tokens.series[attributes.directorySlot];
    },
    statistics() {
      return [
        formatCount(externalBuilt.packageCount, "package"),
        `${formatCount(externalBuilt.fileCount, "file")} importing them`,
        formatCount(externalImportCount, "import"),
      ].join(" · ");
    },
    renderLegend() {
      appendLegendRow({ swatch: createSwatch("package", "large"), name: "Packages", count: externalBuilt.packageCount });
      for (const row of externalBuilt.directories.legend) {
        appendLegendRow({ swatch: createSwatch(row.slot), name: row.name, count: row.count });
      }
      appendLegendNote("Files are coloured by directory. Package size: files importing it. Edge width: imports.");
    },
    describe(node) {
      const graph = externalBuilt.graph;
      const attributes = graph.getNodeAttributes(node);
      if (attributes.kind === "package") {
        const importers = graph.mapInEdges(node, (edge, edgeAttributes, source) => ({
          node: source,
          name: graph.getNodeAttribute(source, "path"),
          detail: `×${edgeAttributes.importCount}`,
          count: edgeAttributes.importCount,
        }));
        const imports = importers.reduce((total, item) => total + item.count, 0);
        return {
          title: attributes.path,
          path: "External package",
          badges: [{ text: formatCount(importers.length, "file") }, { text: formatCount(imports, "import") }],
          sections: [{ title: `Imported by · ${importers.length}`, mark: "var(--graph-incoming)", items: importers, empty: "" }],
        };
      }
      const packages = graph.mapOutEdges(node, (edge, edgeAttributes, source, target) => ({
        node: target,
        name: graph.getNodeAttribute(target, "path"),
        detail: `×${edgeAttributes.importCount}`,
        isPackage: true,
      }));
      return {
        title: attributes.label,
        path: attributes.path,
        badges: [{ swatch: attributes.directorySlot, text: attributes.directory }],
        sections: [{ title: `Packages · ${packages.length}`, mark: "var(--graph-outgoing)", items: packages, empty: "" }],
      };
    },
  });

  const views = { internal: internalView, external: externalView };
  let activeView = internalView;

  // ---------------------------------------------------------------- legend

  function createSwatchFromColor(color) {
    const swatch = createElement("span", "legend-swatch");
    swatch.style.background = color;
    return swatch;
  }

  function appendLegendRow({ swatch, name, count }) {
    const item = createElement("li");
    const row = createElement("div", "legend-item");
    row.append(swatch, createElement("span", "legend-name", name), createElement("span", "legend-count", count.toLocaleString("en")));
    row.title = name;
    item.append(row);
    elements.legendItems.append(item);
  }

  function appendLegendNote(text) {
    const item = createElement("li");
    item.append(createElement("p", "legend-note", text));
    elements.legendItems.append(item);
  }

  const legend = document.getElementById("legend");
  if (window.matchMedia("(max-width: 760px)").matches) legend.open = false;

  function renderLegend() {
    elements.legendControls.replaceChildren();
    elements.legendItems.replaceChildren();
    legend.hidden = activeView.graph.order === 0;
    if (legend.hidden) return;
    activeView.renderLegend();
  }

  // ---------------------------------------------------------------- panel

  function renderPanel(view) {
    if (view !== activeView) return;
    const node = view.selectedNode;
    if (node === null || !view.graph.hasNode(node)) {
      elements.panel.hidden = true;
      return;
    }
    const description = view.describe(node);
    elements.panelTitle.textContent = description.title;
    elements.panelPath.textContent = description.path;

    elements.panelBadges.replaceChildren();
    for (const badge of description.badges) {
      const element = createElement("span", `badge${badge.critical ? " critical" : ""}`);
      if (badge.swatch !== undefined) element.append(createSwatch(badge.swatch));
      element.append(document.createTextNode(badge.text));
      elements.panelBadges.append(element);
    }

    elements.panelBody.replaceChildren();
    for (const section of description.sections) {
      const container = createElement("section", "panel-section");
      const title = createElement("h3", "panel-section-title");
      const mark = createElement("span", "direction-mark");
      mark.style.setProperty("--mark", section.mark);
      title.append(mark, document.createTextNode(section.title));
      container.append(title);
      if (section.items.length === 0) {
        if (section.empty) container.append(createElement("p", "empty-list", section.empty));
      } else {
        const list = createElement("ul", "panel-list");
        section.items
          .slice()
          .sort((first, second) => first.name.localeCompare(second.name))
          .forEach((item) => {
            const entry = createElement("li");
            const button = createElement("button", "link");
            button.type = "button";
            button.title = item.name;
            const name = createElement("span", "link-name");
            const directory = item.isPackage ? "" : parentDirectory(item.name);
            if (directory) name.append(createElement("span", "link-directory", `${directory}/`));
            name.append(document.createTextNode(item.isPackage ? item.name : baseName(item.name)));
            button.append(name, createElement("span", "link-detail", item.detail));
            button.addEventListener("click", () => selectNode(view, item.node));
            button.addEventListener("mouseenter", () => {
              view.hoveredNode = item.node;
              applyFocus(view);
            });
            button.addEventListener("mouseleave", () => {
              view.hoveredNode = null;
              applyFocus(view);
            });
            entry.append(button);
            list.append(entry);
          });
        container.append(list);
      }
      elements.panelBody.append(container);
    }
    elements.panel.hidden = false;
  }

  elements.panelClose.addEventListener("click", () => selectNode(activeView, null));

  // ---------------------------------------------------------------- search

  function renderSearchOptions() {
    const fragment = document.createDocumentFragment();
    activeView.graph.forEachNode((node, attributes) => {
      const option = document.createElement("option");
      option.value = activeView.searchValue(node, attributes);
      const label = activeView.searchLabel(node, attributes);
      if (label) option.label = label;
      fragment.append(option);
    });
    elements.searchOptions.replaceChildren(fragment);
  }

  function findNode(view, query) {
    const trimmed = query.trim();
    if (!trimmed) return null;
    if (view.searchIndex.has(trimmed)) return view.searchIndex.get(trimmed);
    const lowered = trimmed.toLowerCase();
    let best = null;
    let bestScore = Infinity;
    for (const [value, node] of view.searchIndex) {
      const candidate = value.toLowerCase();
      const position = candidate.indexOf(lowered);
      if (position === -1) continue;
      const name = baseName(candidate);
      const score = (name === lowered ? 0 : name.startsWith(lowered) ? 1 : 2) * 100000 + candidate.length;
      if (score < bestScore) {
        bestScore = score;
        best = node;
      }
    }
    return best;
  }

  function runSearch() {
    const node = findNode(activeView, elements.search.value);
    if (node === null) {
      elements.search.setAttribute("aria-invalid", "true");
      return;
    }
    elements.search.removeAttribute("aria-invalid");
    selectNode(activeView, node);
  }

  elements.search.addEventListener("keydown", (event) => {
    if (event.key === "Enter") {
      event.preventDefault();
      runSearch();
    } else if (event.key === "Escape") {
      elements.search.value = "";
      elements.search.blur();
    }
  });
  elements.search.addEventListener("input", () => {
    elements.search.removeAttribute("aria-invalid");
    if (activeView.searchIndex.has(elements.search.value)) runSearch();
  });

  // ---------------------------------------------------------------- camera & layout

  elements.zoomIn.addEventListener("click", () => activeView.renderer && activeView.renderer.getCamera().zoomIn({ duration: 250 }));
  elements.zoomOut.addEventListener("click", () => activeView.renderer && activeView.renderer.getCamera().zoomOut({ duration: 250 }));
  elements.zoomFit.addEventListener("click", () => activeView.renderer && activeView.renderer.getCamera().reset({ duration: 350 }));

  function setLayoutRunning(view, running) {
    if (running) {
      if (!view.layout) {
        const inferred = library.layoutForceAtlas2.inferSettings(view.graph);
        view.layout = new library.FA2Layout(view.graph, {
          settings: { ...inferred, slowDown: 1 + Math.log(view.graph.order + 1) },
        });
      }
      view.layout.start();
    } else if (view.layout) {
      view.layout.stop();
    }
    if (view === activeView) elements.animateLayout.setAttribute("aria-pressed", String(running));
  }

  elements.animateLayout.addEventListener("click", () => {
    if (!activeView.renderer) return;
    const running = Boolean(activeView.layout && activeView.layout.isRunning());
    setLayoutRunning(activeView, !running);
  });

  // ---------------------------------------------------------------- tabs

  function showNotice(title, detail) {
    elements.notice.replaceChildren(createElement("div"));
    const content = elements.notice.firstChild;
    content.append(createElement("strong", "", title), document.createTextNode(detail));
    elements.notice.hidden = false;
  }

  function webGLAvailable() {
    try {
      return Boolean(document.createElement("canvas").getContext("webgl2"));
    } catch (error) {
      return false;
    }
  }

  const hasWebGL = webGLAvailable();

  function showView(name) {
    const next = views[name];
    if (activeView !== next) setLayoutRunning(activeView, false);
    activeView = next;
    for (const view of Object.values(views)) view.container.hidden = view !== next;
    for (const tab of elements.tabs) {
      const selected = tab.dataset.view === name;
      tab.setAttribute("aria-selected", String(selected));
      tab.tabIndex = selected ? 0 : -1;
    }

    elements.notice.hidden = true;
    if (!hasWebGL) {
      showNotice("WebGL 2 is unavailable", "This report draws its graphs with WebGL 2. Enable hardware acceleration or open it in a current browser.");
    } else if (next.graph.order === 0) {
      showNotice(next.emptyMessage[0], next.emptyMessage[1]);
    } else {
      try {
        mountRenderer(next);
        next.renderer.resize();
        next.renderer.refresh();
      } catch (error) {
        showNotice("The graph could not be drawn", String(error && error.message ? error.message : error));
      }
    }

    elements.statistics.textContent = next.statistics();
    elements.search.value = "";
    elements.search.removeAttribute("aria-invalid");
    elements.search.placeholder = name === "internal" ? "Search files" : "Search files and packages";
    elements.animateLayout.setAttribute("aria-pressed", String(Boolean(next.layout && next.layout.isRunning())));
    renderSearchOptions();
    renderLegend();
    renderPanel(next);
  }

  elements.tabs.forEach((tab, index) => {
    tab.addEventListener("click", () => showView(tab.dataset.view));
    tab.addEventListener("keydown", (event) => {
      if (event.key !== "ArrowRight" && event.key !== "ArrowLeft") return;
      const offset = event.key === "ArrowRight" ? 1 : -1;
      const target = elements.tabs[(index + offset + elements.tabs.length) % elements.tabs.length];
      target.focus();
      showView(target.dataset.view);
    });
  });

  // ---------------------------------------------------------------- keyboard

  document.addEventListener("keydown", (event) => {
    const typing = event.target instanceof HTMLInputElement;
    if (event.key === "/" && !typing) {
      event.preventDefault();
      elements.search.focus();
      elements.search.select();
    } else if (event.key === "Escape" && !typing && activeView.selectedNode !== null) {
      selectNode(activeView, null);
    }
  });

  window.addEventListener("pagehide", () => {
    for (const view of Object.values(views)) {
      if (view.layout) view.layout.kill();
    }
  });

  showView("internal");
})();
