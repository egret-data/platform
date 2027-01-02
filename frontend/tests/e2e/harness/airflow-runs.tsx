// E2E-only page: the pipeline run pages without the app around them, because the route that mounts them
// in PipelinesRoutes lands in a later commit. The spec mocks `/api` with `page.route`.
import { QueryClientProvider } from "@tanstack/react-query";
import ReactDOM from "react-dom/client";
import { HashRouter, Route, Routes, useLocation } from "react-router-dom";
import "@/index.css";
import { queryClient } from "@/api/queryClient";
import { AuthContext } from "@/auth/useAuth";
import { ThemeProvider } from "@/components/theme-provider";
import { TooltipProvider } from "@/components/ui/tooltip";
import AirflowRoutes from "@/routes/pipelines/airflow/AirflowRoutes";
import PipelinesIndex from "@/routes/pipelines/airflow/PipelinesIndex";

const me = { user_id: "u-e2e", email: "e2e@example.test", platform_roles: [], permissions: [] };

function Elsewhere() {
  return <p>Somewhere else: {useLocation().pathname}</p>;
}

ReactDOM.createRoot(document.getElementById("root")!).render(
  <ThemeProvider defaultTheme="light" storageKey="egret-theme">
    <QueryClientProvider client={queryClient}>
      <AuthContext.Provider value={{ me, isLoading: false }}>
        <TooltipProvider>
          <HashRouter>
            <main>
              <Routes>
                <Route path="/pipelines/:workspace" element={<PipelinesIndex />} />
                <Route path="/pipelines/:workspace/airflow/*" element={<AirflowRoutes />} />
                <Route path="*" element={<Elsewhere />} />
              </Routes>
            </main>
          </HashRouter>
        </TooltipProvider>
      </AuthContext.Provider>
    </QueryClientProvider>
  </ThemeProvider>,
);
