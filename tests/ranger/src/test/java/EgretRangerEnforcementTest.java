import org.apache.ranger.authorization.hadoop.config.RangerPluginConfig;
import org.apache.ranger.authorization.utils.JsonUtils;
import org.apache.ranger.plugin.model.RangerPolicy;
import org.apache.ranger.plugin.policyengine.*;
import org.apache.ranger.plugin.util.ServicePolicies;
import org.junit.Test;
import java.nio.file.Files;
import java.nio.file.Paths;
import java.util.*;
import static org.junit.Assert.*;

public class EgretRangerEnforcementTest {
    private RangerPolicyEngineImpl engine() throws Exception {
        // Read to a String: jsonToObject(String, Class) exists at every version this
        // harness runs (2.4.0 through 2.8.0). The Reader overload does NOT exist at
        // 2.4.0, so the String form is the one that works across the whole range.
        String json = new String(Files.readAllBytes(Paths.get("fixtures/service-policies.json")));
        ServicePolicies sp = JsonUtils.jsonToObject(json, ServicePolicies.class);
        // A null pluginContext still makes PolicyEngine.<init> NPE at 2.5.0 (reproduced
        // 2026-09-28), so build a minimal one -- this is not a 2.4.0-only workaround.
        // RangerPluginConfig lives in org.apache.ranger.authorization.hadoop.config.
        RangerPluginConfig cfg = new RangerPluginConfig(
                "trino", "trino_prod", "egret", null, null, new RangerPolicyEngineOptions());
        RangerPluginContext ctx = new RangerPluginContext(cfg);
        return new RangerPolicyEngineImpl(sp, ctx, null);
    }
    private RangerAccessRequestImpl req(String user, String access) {
        Map<String,Object> m = new HashMap<>();
        m.put("catalog","hive"); m.put("schema","default"); m.put("table","t"); m.put("column","email");
        return request(user, access, m);
    }
    // Row filtering is a table-level decision; the Trino rowFilterDef has no `column`
    // resource, so the request resource must stop at the table for the filter to match.
    private RangerAccessRequestImpl tableReq(String user, String access) {
        Map<String,Object> m = new HashMap<>();
        m.put("catalog","hive"); m.put("schema","default"); m.put("table","t");
        return request(user, access, m);
    }
    // A FRESH request per evaluation, deliberately. `preProcess` early-returns
    // on `ISREQUESTPREPROCESSED`; `setResource` clears that flag, `setUser`
    // does not (javap -c, 2.5.0). Reusing one request and only changing the
    // user would evaluate every case after the first against a stale
    // `token:USER` — failing OPEN, and silently.
    private RangerAccessRequestImpl request(String user, String access, Map<String,Object> m) {
        RangerAccessRequestImpl r = new RangerAccessRequestImpl();
        r.setResource(new RangerAccessResourceImpl(m));
        r.setUser(user); r.setUserGroups(Set.of()); r.setAccessType(access);
        return r;
    }
    @Test public void aliceSelectAllowed() throws Exception {
        RangerAccessResult res = engine().evaluatePolicies(req("alice","select"), RangerPolicy.POLICY_TYPE_ACCESS, null);
        assertTrue("alice should be allowed select", res.getIsAllowed());
    }
    @Test public void bobSelectDenied() throws Exception {
        RangerAccessResult res = engine().evaluatePolicies(req("bob","select"), RangerPolicy.POLICY_TYPE_ACCESS, null);
        assertFalse("bob has no policy -> not allowed", res.getIsAllowed());
    }
    @Test public void emailMasked() throws Exception {
        RangerAccessResult res = engine().evaluatePolicies(req("alice","select"), RangerPolicy.POLICY_TYPE_DATAMASK, null);
        assertEquals("MASK_HASH", res.getMaskType());
    }
    @Test public void rowFilterApplied() throws Exception {
        RangerAccessResult res = engine().evaluatePolicies(tableReq("alice","select"), RangerPolicy.POLICY_TYPE_ROWFILTER, null);
        assertEquals("country = 'US'", res.getFilterExpr());
    }
    // `build` compiles to drop + alter (egret-perm engine_accesses(Build)), never grant/revoke:
    // the run-as account of a dbt job can rebuild its models but cannot hand rights on.
    @Test public void buildAllowsDropAndAlterButNeverGrantOrRevoke() throws Exception {
        for (String ok : new String[]{"select", "create", "drop", "alter"}) {
            assertTrue("carol (build) should be allowed " + ok,
                engine().evaluatePolicies(req("carol", ok), RangerPolicy.POLICY_TYPE_ACCESS, null).getIsAllowed());
        }
        for (String no : new String[]{"grant", "revoke"}) {
            assertFalse("carol (build) must not " + no,
                engine().evaluatePolicies(req("carol", no), RangerPolicy.POLICY_TYPE_ACCESS, null).getIsAllowed());
        }
    }
    // The baseline `egret-user-system-metadata` opens ONE schema to everybody. It must not open
    // data: dave has no other policy, so beyond system.metadata he is refused everywhere
    // (what system.metadata.table_comments lists is then filtered by Trino through these same
    // checks, so he sees only what he holds some right on).
    private RangerAccessRequestImpl at(String user, String access, String catalog, String schema, String table) {
        Map<String,Object> m = new HashMap<>();
        m.put("catalog", catalog); m.put("schema", schema); m.put("table", table); m.put("column", "*");
        return request(user, access, m);
    }
    @Test public void systemMetadataBaselineOpensThatSchemaAndNothingElse() throws Exception {
        assertTrue("dave reads system.metadata",
            engine().evaluatePolicies(at("dave","select","system","metadata","table_comments"), RangerPolicy.POLICY_TYPE_ACCESS, null).getIsAllowed());
        String[][] refused = {
            {"hive","default","t"}, {"lake","s1","t2"}, {"system","runtime","queries"}, {"system","jdbc","columns"}, {"memory","default","t"},
        };
        for (String[] r : refused) {
            assertFalse("dave must not select " + String.join(".", r),
                engine().evaluatePolicies(at("dave","select",r[0],r[1],r[2]), RangerPolicy.POLICY_TYPE_ACCESS, null).getIsAllowed());
        }
        for (String no : new String[]{"insert", "create", "drop", "alter", "grant"}) {
            assertFalse("dave must not " + no + " in system.metadata",
                engine().evaluatePolicies(at("dave",no,"system","metadata","table_comments"), RangerPolicy.POLICY_TYPE_ACCESS, null).getIsAllowed());
        }
    }
    // A schema-scoped read grant (erin: select on lake.s1) compiles to a second policy, the
    // implied read of lake.information_schema (egret-perm-ir `implied_information_schema`):
    // dbt selects from information_schema.schemata, and the engine checks that select as a read
    // of lake/information_schema/schemata/schema_name. Trino then filters the ROWS of
    // information_schema with these same per-object checks (filterSchemas/filterTables/
    // filterColumns ask the plugin about each schema, table and column), so erin lists s1 and
    // nothing of s2, and cannot read another catalog's information_schema.
    @Test public void readOnASchemaOpensInformationSchemaButListsOnlyThatSchema() throws Exception {
        for (String t : new String[]{"schemata", "tables", "columns"}) {
            assertTrue("erin selects lake.information_schema." + t,
                engine().evaluatePolicies(at("erin","select","lake","information_schema",t), RangerPolicy.POLICY_TYPE_ACCESS, null).getIsAllowed());
        }
        assertTrue("erin selects lake.s1.t",
            engine().evaluatePolicies(at("erin","select","lake","s1","t"), RangerPolicy.POLICY_TYPE_ACCESS, null).getIsAllowed());
        String[][] refused = {
            {"lake","s2","t"}, {"lake","s2","orders"}, {"hive","information_schema","schemata"}, {"hive","default","t"},
        };
        for (String[] r : refused) {
            assertFalse("erin must not select " + String.join(".", r),
                engine().evaluatePolicies(at("erin","select",r[0],r[1],r[2]), RangerPolicy.POLICY_TYPE_ACCESS, null).getIsAllowed());
        }
        // Writes on information_schema stay refused: the implied policy carries select only.
        for (String no : new String[]{"insert", "create", "drop", "alter", "grant"}) {
            assertFalse("erin must not " + no + " in information_schema",
                engine().evaluatePolicies(at("erin",no,"lake","information_schema","tables"), RangerPolicy.POLICY_TYPE_ACCESS, null).getIsAllowed());
        }
        // Control, the failure QA measured (run 91be8825): frank holds the schema grant alone, with
        // no information_schema policy, and is refused the select of information_schema.schemata.
        assertTrue("frank selects lake.s1.t", engine().evaluatePolicies(at("frank","select","lake","s1","t"), RangerPolicy.POLICY_TYPE_ACCESS, null).getIsAllowed());
        assertFalse("without the implied policy the schemata select is refused",
            engine().evaluatePolicies(at("frank","select","lake","information_schema","schemata"), RangerPolicy.POLICY_TYPE_ACCESS, null).getIsAllowed());
    }
}
