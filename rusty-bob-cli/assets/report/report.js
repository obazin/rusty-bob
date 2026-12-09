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
  const GENERIC_FILE_NAME =
    /^(mod\.rs|lib\.rs|main\.rs|__init__\.py|__main__\.py|index\.[cm]?[jt]sx?|package-info\.java|\+[a-z]+(@[^.]*)?(\.server)?\.(svelte|[jt]s)|(page|layout|route|loading|error|template|not-found|default)\.[jt]sx?)$/;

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
        flagged: node.tightly_coupled,
      });
    });
    data.edges.forEach((edge) => {
      graph.addDirectedEdge(names[edge.source], names[edge.target], { kind: edge.kind, size: 1.2 });
    });

    graph.forEachNode((node) => {
      graph.setNodeAttribute(node, "size", Math.min(5 + 1.8 * Math.sqrt(graph.inDegree(node)), 18));
    });
    graph.forEachEdge((edge, attributes, source, target, sourceAttributes, targetAttributes) => {
      graph.setEdgeAttribute(edge, "flagged", sourceAttributes.tightlyCoupled && targetAttributes.tightlyCoupled);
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
    if (graphState.highlightFlagged) return attributes.flagged ? "auto" : "hidden";
    return attributes.alwaysLabel ? "visible" : "auto";
  }

  function nodeDepth(attributes, state, graphState) {
    if (state.isHovered || state.isSelected) return "topNodes";
    if (graphState.hasFocus && state.isFocused) return "topNodes";
    if (graphState.highlightFlagged && attributes.flagged) return "topNodes";
    return "nodes";
  }

  function edgeColor(attributes, state, graphState) {
    if (graphState.hasFocus) {
      if (state.focusDirection === "outgoing") return tokens.outgoing;
      if (state.focusDirection === "incoming") return tokens.incoming;
      return tokens.edgeDimmed;
    }
    if (graphState.highlightFlagged) return attributes.flagged ? tokens.critical : tokens.edgeDimmed;
    if (graphState.showFlaggedEdges && attributes.flagged) return tokens.critical;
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
      customGraphState: {
        hasFocus: false,
        crowdedFocus: false,
        highlightFlagged: false,
        showFlaggedEdges: Boolean(view.showFlaggedEdges),
      },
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
    if (view.mounted) view.mounted(view);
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
      if (graphState.highlightFlagged && !graphState.hasFocus) {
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
          internalView.renderer.setGraphState({ highlightFlagged: checkbox.checked });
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

  // ---------------------------------------------------------------- components view

  /** Atomic design layers, top to bottom, with their fixed palette slots. */
  const LAYERS = [
    { key: "route", name: "Routes", slot: 1 },
    { key: "page", name: "Pages & screens", slot: 2 },
    { key: "template", name: "Templates", slot: 3 },
    { key: "organism", name: "Organisms", slot: 4 },
    { key: "molecule", name: "Molecules", slot: 5 },
    { key: "atom", name: "Atoms", slot: 6 },
  ];
  const UNLAYERED = { key: null, name: "Outside the layers", slot: 0 };
  /** Layout spacing, in graph units: between nodes, between area columns, between bands. */
  const COMPONENT_SPACING = { node: 1, column: 1.6, band: 2.4, margin: 5 };

  function layerOf(key) {
    return LAYERS.find((layer) => layer.key === key) || UNLAYERED;
  }

  function areaLabel(area) {
    return area ? baseName(area) : "./";
  }

  /**
   * The longest chain of renders below each node, among `members`: 0 for a
   * file rendering no component of the tree. Cycles count once.
   */
  function renderDepths(graph, members) {
    const depths = new Map();
    const visiting = new Set();
    const depthOf = (node) => {
      if (depths.has(node)) return depths.get(node);
      if (visiting.has(node)) return 0;
      visiting.add(node);
      let depth = 0;
      graph.forEachOutNeighbor(node, (target) => {
        if (members.has(target)) depth = Math.max(depth, depthOf(target) + 1);
      });
      visiting.delete(node);
      depths.set(node, depth);
      return depth;
    };
    for (const node of members) depthOf(node);
    return depths;
  }

  /**
   * Bands of nodes, top to bottom: the atomic layers present, with files
   * outside them last. A tree without layer folders is banded by render
   * depth instead, routes still on top.
   */
  function componentBands(graph) {
    const layered = graph.someNode((node, attributes) => attributes.layer !== null && attributes.layer !== "route");
    const bands = [];
    if (layered) {
      for (const layer of [...LAYERS, UNLAYERED]) {
        const members = graph.filterNodes((node, attributes) => attributes.layer === layer.key);
        if (members.length > 0) bands.push({ name: layer.name, members });
      }
      return { layered, bands };
    }
    const routes = graph.filterNodes((node, attributes) => attributes.layer === "route");
    if (routes.length > 0) bands.push({ name: "Routes", members: routes });
    const others = new Set(graph.filterNodes((node, attributes) => attributes.layer !== "route"));
    const depths = renderDepths(graph, others);
    const deepest = Math.max(-1, ...depths.values());
    for (let depth = deepest; depth >= 0; depth -= 1) {
      const members = Array.from(others).filter((node) => depths.get(node) === depth);
      if (members.length === 0) continue;
      const name = depth === 0 ? "Render no component" : `${depth} ${depth === 1 ? "level" : "levels"} of components below`;
      bands.push({ name, members });
    }
    return { layered, bands };
  }

  /**
   * Lays the bands out as a grid: one row of cells per band, one column per
   * area (the `column` attribute), so a feature's organisms sit above its
   * molecules and atoms. Areas
   * go from the highest layer they reach to the lowest, and among equals the
   * most shared (rendered from the most other areas) to the right, where a
   * design system ends up. Within a cell, nodes move towards the files they
   * render and are rendered by, over a few sweeps.
   */
  function layOutComponents(graph, bands) {
    const bandOfNode = new Map();
    bands.forEach((band, index) => band.members.forEach((node) => bandOfNode.set(node, index)));
    const areas = new Map();
    graph.forEachNode((node, attributes) => {
      if (!areas.has(attributes.column)) areas.set(attributes.column, { name: attributes.column, top: Infinity, renderedFrom: new Set() });
      const area = areas.get(attributes.column);
      area.top = Math.min(area.top, bandOfNode.get(node));
    });
    graph.forEachEdge((edge, attributes, source, target, sourceAttributes, targetAttributes) => {
      if (sourceAttributes.column !== targetAttributes.column) areas.get(targetAttributes.column).renderedFrom.add(sourceAttributes.column);
    });
    const orderedAreas = Array.from(areas.values()).sort(
      (first, second) =>
        first.top - second.top || first.renderedFrom.size - second.renderedFrom.size || first.name.localeCompare(second.name),
    );

    // cells[band][area] = nodes, and each area's width in nodes.
    const cells = bands.map(() => new Map());
    graph.forEachNode((node, attributes) => {
      const row = cells[bandOfNode.get(node)];
      if (!row.has(attributes.column)) row.set(attributes.column, []);
      row.get(attributes.column).push(node);
    });
    for (const row of cells) for (const members of row.values()) members.sort((first, second) => first.localeCompare(second));
    const columns = [];
    // A margin on the left for the band names.
    let left = COMPONENT_SPACING.margin;
    for (const area of orderedAreas) {
      const largest = Math.max(...cells.map((row) => (row.get(area.name) || []).length));
      // Cells are wider than tall, the more so the more bands there are, so
      // that the grid keeps the proportions of a screen.
      const perRow = Math.max(1, Math.ceil(Math.sqrt(largest) * Math.max(1.4, bands.length / 4)));
      const width = Math.min(largest, perRow);
      columns.push({ area: area.name, left, width, perRow });
      left += width * COMPONENT_SPACING.node + COMPONENT_SPACING.column;
    }
    const bandRows = cells.map((row) =>
      Math.max(1, ...columns.map((column) => Math.ceil((row.get(column.area) || []).length / column.perRow))),
    );
    const bandTops = [];
    let top = 0;
    bandRows.forEach((rows) => {
      bandTops.push(top);
      top += rows * COMPONENT_SPACING.node + COMPONENT_SPACING.band;
    });

    const place = () => {
      cells.forEach((row, band) => {
        for (const column of columns) {
          const members = row.get(column.area) || [];
          const width = Math.min(members.length, column.perRow);
          const offset = column.left + ((column.width - width) * COMPONENT_SPACING.node) / 2;
          members.forEach((node, index) => {
            graph.mergeNodeAttributes(node, {
              x: offset + (index % column.perRow) * COMPONENT_SPACING.node,
              // Sigma draws y upwards: the first band on top.
              y: -(bandTops[band] + Math.floor(index / column.perRow) * COMPONENT_SPACING.node),
            });
          });
        }
      });
    };
    place();
    for (let sweep = 0; sweep < 4; sweep += 1) {
      for (const row of cells) {
        for (const members of row.values()) {
          const pull = new Map(
            members.map((node) => {
              const neighbours = graph.neighbors(node);
              const x = neighbours.length === 0
                ? graph.getNodeAttribute(node, "x")
                : neighbours.reduce((total, other) => total + graph.getNodeAttribute(other, "x"), 0) / neighbours.length;
              return [node, x];
            }),
          );
          members.sort((first, second) => pull.get(first) - pull.get(second) || first.localeCompare(second));
        }
      }
      place();
    }
    return {
      bands: bands.map((band, index) => ({
        name: band.name,
        count: band.members.length,
        top: -bandTops[index],
        bottom: -(bandTops[index] + (bandRows[index] - 1) * COMPONENT_SPACING.node),
      })),
      columns: columns.map((column) => ({
        area: column.area,
        center: column.left + ((column.width - 1) * COMPONENT_SPACING.node) / 2,
        width: column.width,
        // The top of the first band holding the area.
        top: -bandTops[cells.findIndex((row) => row.has(column.area))],
      })),
      left: 0,
    };
  }

  function buildComponentGraph(data) {
    const graph = new DirectedGraph();
    const names = data.nodes.map((node) => node.name);
    data.nodes.forEach((node) => {
      graph.addNode(node.name, {
        x: 0,
        y: 0,
        label: fileLabel(node.name),
        path: node.name,
        layer: node.layer,
        area: node.area,
        components: node.components,
        flagged: false,
      });
    });
    data.edges.forEach((edge) => {
      graph.addDirectedEdge(names[edge.source], names[edge.target], {
        usageCount: edge.usage_count,
        components: edge.components,
        flagged: edge.upward,
        size: Math.min(1 + 0.5 * Math.log2(edge.usage_count), 3),
      });
      if (edge.upward) {
        graph.setNodeAttribute(names[edge.source], "flagged", true);
        graph.setNodeAttribute(names[edge.target], "flagged", true);
      }
    });
    graph.forEachNode((node) => {
      graph.setNodeAttribute(node, "size", Math.min(4 + 1.6 * Math.sqrt(graph.inDegree(node)), 14));
    });

    const { layered, bands } = componentBands(graph);
    // Without layer folders, areas are mere directories, often hundreds:
    // columns follow the directory groups the internal view colours by.
    const groups = layered ? null : directoryGroups(graph.nodes());
    graph.forEachNode((node, attributes) => {
      graph.setNodeAttribute(node, "column", layered ? attributes.area : groups.get(node));
    });
    const layout = layOutComponents(graph, bands);
    const areaOfNode = new Map(
      graph.mapNodes((node, attributes) => [node, layered ? areaLabel(attributes.column) : attributes.column]),
    );
    const areas = assignSlots(areaOfNode);
    graph.forEachNode((node, attributes) => {
      graph.mergeNodeAttributes(node, {
        layerSlot: layerOf(attributes.layer).slot,
        areaName: areaOfNode.get(node),
        areaSlot: areas.slotOfGroup.get(areaOfNode.get(node)),
      });
    });
    const upwardCount = data.edges.filter((edge) => edge.upward).length;
    return { graph, layered, layout, areas, upwardCount };
  }

  const componentBuilt = buildComponentGraph(reportData.components);
  const componentState = { colorBy: "layer", highlightUpward: false };
  const componentContainer = document.getElementById("view-components");
  const gridLabels = createElement("div", "grid-labels");
  gridLabels.setAttribute("aria-hidden", "true");

  /** Band names on the left edge, area names above their columns, following the camera. */
  function placeGridLabels(view) {
    const renderer = view.renderer;
    if (!renderer || view.container.hidden) return;
    const { layout } = componentBuilt;
    if (!gridLabels.isConnected) {
      gridLabels.replaceChildren();
      for (const band of layout.bands) gridLabels.append(createElement("span", "grid-label band-label", band.name));
      for (const column of layout.columns) {
        const name = componentBuilt.layered ? areaLabel(column.area) : column.area;
        gridLabels.append(createElement("span", "grid-label column-label", name));
      }
      view.container.append(gridLabels);
    }
    const labels = gridLabels.children;
    const height = view.container.clientHeight;
    layout.bands.forEach((band, index) => {
      const top = renderer.graphToViewport({ x: layout.left, y: band.top }).y;
      const bottom = renderer.graphToViewport({ x: layout.left, y: band.bottom }).y;
      const middle = (top + bottom) / 2;
      const label = labels[index];
      label.style.transform = `translate(16px, ${Math.round(middle)}px) translateY(-50%)`;
      label.hidden = middle < 0 || middle > height;
    });
    const unit = Math.abs(
      renderer.graphToViewport({ x: 1, y: 0 }).x - renderer.graphToViewport({ x: 0, y: 0 }).x,
    );
    layout.columns.forEach((column, index) => {
      const point = renderer.graphToViewport({ x: column.center, y: column.top + COMPONENT_SPACING.band / 2 });
      const label = labels[layout.bands.length + index];
      label.style.transform = `translate(${Math.round(point.x)}px, ${Math.round(point.y)}px) translate(-50%, -50%)`;
      label.hidden = unit * (column.width + COMPONENT_SPACING.column) < 36;
    });
  }

  function componentNames(names, count) {
    const shown = names.slice(0, 3).join(", ");
    const more = names.length > 3 ? ` +${names.length - 3}` : "";
    return `${shown}${more} ×${count}`;
  }

  const componentView = createView("components", componentContainer, componentBuilt, {
    directed: true,
    fixedLayout: true,
    showFlaggedEdges: true,
    emptyMessage: ["No UI components", "No file of this tree defines or renders a JSX or Svelte component."],
    searchPlaceholder: "Search components",
    searchValue: (node, attributes) => attributes.path,
    searchLabel: () => null,
    mounted(view) {
      view.renderer.on("afterRender", () => placeGridLabels(view));
    },
    nodeColor(attributes, state, graphState) {
      if (graphState.highlightFlagged && !graphState.hasFocus) {
        return attributes.flagged ? tokens.critical : tokens.nodeDimmed;
      }
      if (graphState.hasFocus && !state.isFocused) return tokens.nodeDimmed;
      return tokens.series[componentState.colorBy === "layer" ? attributes.layerSlot : attributes.areaSlot];
    },
    statistics() {
      const graph = componentBuilt.graph;
      return [
        formatCount(graph.order, "component file"),
        formatCount(graph.size, "render link"),
        formatCount(componentBuilt.upwardCount, "upward render"),
        formatCount(componentBuilt.layout.columns.length, "area"),
      ].join(" · ");
    },
    renderLegend() {
      const colorBy = createElement("div");
      colorBy.append(createElement("span", "control-label", "Colour by"));
      const segmented = createElement("div", "segmented");
      segmented.setAttribute("role", "group");
      segmented.setAttribute("aria-label", "Colour by");
      for (const [value, label] of [
        ["layer", "Layer"],
        ["area", "Area"],
      ]) {
        const button = createElement("button", "", label);
        button.type = "button";
        button.setAttribute("aria-pressed", String(componentState.colorBy === value));
        button.addEventListener("click", () => {
          componentState.colorBy = value;
          renderLegend();
          if (componentView.renderer) componentView.renderer.refresh({ skipIndexation: true });
          renderPanel(componentView);
        });
        segmented.append(button);
      }
      colorBy.append(segmented);

      const toggle = createElement("label", "switch");
      toggle.append(createElement("span", "", `Upward renders only (${componentBuilt.upwardCount.toLocaleString("en")})`));
      const checkbox = createElement("input");
      checkbox.type = "checkbox";
      checkbox.checked = componentState.highlightUpward;
      checkbox.disabled = componentBuilt.upwardCount === 0;
      checkbox.addEventListener("change", () => {
        componentState.highlightUpward = checkbox.checked;
        if (componentView.renderer) {
          componentView.renderer.setGraphState({ highlightFlagged: checkbox.checked });
          componentView.renderer.refresh({ skipIndexation: true });
        }
        renderLegend();
      });
      toggle.append(checkbox);
      elements.legendControls.append(colorBy, toggle);

      if (componentState.colorBy === "layer") {
        const counts = new Map();
        componentBuilt.graph.forEachNode((node, attributes) => {
          const layer = layerOf(attributes.layer);
          counts.set(layer, (counts.get(layer) || 0) + 1);
        });
        for (const layer of [...LAYERS, UNLAYERED]) {
          if (counts.has(layer)) appendLegendRow({ swatch: createSwatch(layer.slot), name: layer.name, count: counts.get(layer) });
        }
      } else {
        for (const row of componentBuilt.areas.legend) appendLegendRow({ swatch: createSwatch(row.slot), name: row.name, count: row.count });
      }
      appendLegendRow({
        swatch: createSwatchFromColor("var(--graph-critical)"),
        name: "Renders a higher layer",
        count: componentBuilt.upwardCount,
      });
      appendLegendNote(
        componentBuilt.layered
          ? "Layers come from folders (atoms, molecules, organisms, templates or layouts, pages or screens or views); columns are the areas holding them. Arrows go from a file to the components it renders. Size: files rendering it. Tests and stories are left out."
          : "No atomic design folders: files are banded by how many levels of components they render below them, and columns are directory groups. Arrows go from a file to the components it renders. Size: files rendering it. Tests and stories are left out.",
      );
    },
    describe(node) {
      const graph = componentBuilt.graph;
      const attributes = graph.getNodeAttributes(node);
      const layer = layerOf(attributes.layer);
      const badges = [
        { swatch: layer.slot, text: layer.name },
        { swatch: attributes.areaSlot, text: attributes.area || "./" },
      ];
      const upward = graph.filterOutEdges(node, (edge, edgeAttributes) => edgeAttributes.flagged).length;
      if (upward > 0) badges.push({ critical: true, text: "Renders a higher layer" });
      if (graph.filterInEdges(node, (edge, edgeAttributes) => edgeAttributes.flagged).length > 0) {
        badges.push({ critical: true, text: "Rendered by a lower layer" });
      }
      if (graph.inDegree(node) === 0 && attributes.layer !== "route") badges.push({ text: "Never rendered" });
      const describeEdge = (edgeAttributes, other) => ({
        node: other,
        name: graph.getNodeAttribute(other, "path"),
        detail: componentNames(edgeAttributes.components, edgeAttributes.usageCount),
        critical: edgeAttributes.flagged,
      });
      const renders = graph.mapOutEdges(node, (edge, edgeAttributes, source, target) => describeEdge(edgeAttributes, target));
      const renderedBy = graph.mapInEdges(node, (edge, edgeAttributes, source) => describeEdge(edgeAttributes, source));
      const sections = [
        { title: `Renders · ${renders.length}`, mark: "var(--graph-outgoing)", items: renders, empty: "Renders no component of the tree." },
        { title: `Rendered by · ${renderedBy.length}`, mark: "var(--graph-incoming)", items: renderedBy, empty: "No file of the tree renders it." },
      ];
      if (attributes.components.length > 0) {
        sections.unshift({
          title: `Defines · ${attributes.components.length}`,
          mark: "var(--graph-node)",
          items: attributes.components.map((name) => ({ name, detail: "" })),
          empty: "",
        });
      }
      return { title: attributes.label, path: attributes.path, badges, sections };
    },
  });

  const views = { internal: internalView, external: externalView, components: componentView };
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
            if (item.node === undefined) {
              entry.append(createElement("span", "link link-static", item.name));
              list.append(entry);
              return;
            }
            const button = createElement("button", `link${item.critical ? " critical" : ""}`);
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
    if (!activeView.renderer || activeView.fixedLayout) return;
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
    elements.search.placeholder = next.searchPlaceholder || (name === "internal" ? "Search files" : "Search files and packages");
    elements.animateLayout.setAttribute("aria-pressed", String(Boolean(next.layout && next.layout.isRunning())));
    elements.animateLayout.disabled = Boolean(next.fixedLayout);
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
