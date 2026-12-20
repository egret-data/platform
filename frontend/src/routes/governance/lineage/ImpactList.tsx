import { Link } from "react-router-dom";
import { KIND_ICON } from "@/routes/governance/data/CatalogTree";
import { pathToUrl } from "@/routes/governance/data/objectPath";
import { NodeFlags } from "@/routes/governance/lineage/NodeFlags";
import { downstreamOf, type GraphNode, type LineageGraph } from "@/routes/governance/lineage/lineageGraph";
import { Section } from "@/routes/governance/tabParts";

/** The selected object's facts: where it is, its view facts and, when its readers may be missing, why. */
export function SelectedObject({ node, linkable }: { node: GraphNode; linkable: boolean }) {
  const v = node.view;
  const mode = v ? (v.securityMode === "unknown" ? "Unknown" : v.securityMode.toUpperCase()) : null;
  return (
    <Section title="Selected object">
      <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-6 gap-y-1 text-sm">
        <dt className="text-muted-foreground">Name</dt>
        <dd className="break-all font-medium">
          {linkable ? (
            <Link
              to={pathToUrl({ catalog: node.ref.catalog, schema: node.ref.schema, object: node.ref.name })}
              className="underline-offset-2 hover:underline"
            >
              {`${node.ref.catalog}.${node.ref.schema}.${node.ref.name}`}
            </Link>
          ) : (
            `${node.ref.catalog}.${node.ref.schema}.${node.ref.name}`
          )}
        </dd>
        <dt className="text-muted-foreground">Kind</dt>
        <dd>{node.kind === "unknown" ? "Not known until expanded" : KIND_ICON[node.kind].label}</dd>
        {mode ? (
          <>
            <dt className="text-muted-foreground">Security mode</dt>
            <dd>{mode}</dd>
          </>
        ) : null}
        {v?.securityMode === "definer" ? (
          <>
            <dt className="text-muted-foreground">Owner</dt>
            <dd className="break-all">{v.owner ?? "None"}</dd>
          </>
        ) : null}
        {node.incomplete !== null ? (
          <>
            <dt className="text-muted-foreground">Why it may be incomplete</dt>
            <dd>{node.incomplete}</dd>
          </>
        ) : null}
      </dl>
    </Section>
  );
}

/**
 * What reads the selected object, directly or through other views, nearest
 * first, with each reader's clearance flags. It walks only what has been
 * expanded, and says how much it could not see.
 */
export function ImpactList({ graph, selected }: { graph: LineageGraph; selected: GraphNode }) {
  const impact = downstreamOf(graph, selected.key);
  const unread = impact.filter((d) => !d.node.loaded).length;
  return (
    <Section title="Downstream impact">
      {impact.length === 0 ? (
        <p className="text-sm text-muted-foreground">
          {selected.loaded ? "Nothing recorded reads this object." : "Expand this object to see what reads it."}
          {selected.incomplete !== null ? " This may be incomplete." : ""}
        </p>
      ) : (
        <ul className="divide-y rounded-md border text-sm">
          {impact.map(({ node, hops }) => (
            <li key={node.key} className="flex flex-wrap items-center gap-x-3 gap-y-1 px-3 py-2">
              <span className="break-all font-medium">{node.ref.name}</span>
              <span className="text-xs text-muted-foreground">
                {node.ref.catalog}.{node.ref.schema} · {node.kind === "unknown" ? "Not known" : KIND_ICON[node.kind].label}
              </span>
              <span className="text-xs tabular-nums text-muted-foreground">{hops === 1 ? "1 hop" : `${hops} hops`}</span>
              <NodeFlags node={node} />
            </li>
          ))}
        </ul>
      )}
      {unread > 0 ? (
        <p className="text-sm text-muted-foreground">
          {unread === 1
            ? "1 object has not been expanded; what reads it is not known."
            : `${unread} objects have not been expanded; what reads them is not known.`}
        </p>
      ) : null}
    </Section>
  );
}
