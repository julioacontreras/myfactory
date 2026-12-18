import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { createBrowserRouter, Navigate, RouterProvider } from "react-router";

import "@fontsource-variable/inter";
import "@fontsource-variable/outfit";
import "@fontsource-variable/jetbrains-mono";
import "./index.css";
import { Layout } from "./components/Layout";
import { Analyze } from "./pages/Analyze";
import { AnalysisTab } from "./components/analyze/AnalysisTab";
import { CodeTab } from "./components/analyze/CodeTab";
import { SourceTab } from "./components/analyze/SourceTab";
import { Databases } from "./pages/Databases";
import { Code, CodeWorkspace } from "./pages/Code";
import { ModulePage, ModulesRedirect, PlanRedirect } from "./pages/ModulePlan";
import { ModuleDetails } from "./pages/ModuleDetails";
import { Models } from "./pages/Models";
import { Modules } from "./pages/Modules";
import { CodeTicket, TicketRepos, TicketSettings, TicketTasks } from "./pages/CodeTicket";
import { Projects } from "./pages/Projects";
import { Settings } from "./pages/Settings";
import { Ship } from "./pages/Ship";
import { Tracking } from "./pages/Tracking";
import { Verifier } from "./pages/Verifier";

const router = createBrowserRouter([
  { path: "/", element: <Projects /> },
  {
    path: "/p/:projectId",
    element: <Layout />,
    children: [
      { index: true, element: <Navigate to="analyze" replace /> },
      {
        path: "analyze",
        element: <Analyze />,
        children: [
          { index: true, element: <SourceTab /> },
          { path: "analysis", element: <AnalysisTab /> },
          { path: "code", element: <CodeTab /> },
        ],
      },
      { path: "database", element: <Databases /> },
      {
        path: "code",
        element: <Code />,
        children: [
          { index: true, element: <Navigate to="modules" replace /> },
          { path: "modules", element: <Modules /> },
          { path: "modules/:moduleId", element: <ModulePage /> },
          { path: "modules/:moduleId/details", element: <ModuleDetails /> },
          {
            path: "ticket",
            element: <CodeTicket />,
            children: [
              { index: true, element: <Navigate to="tasks" replace /> },
              { path: "tasks", element: <TicketTasks /> },
              { path: "repos", element: <TicketRepos /> },
              { path: "settings", element: <TicketSettings /> },
            ],
          },
          { path: "workspace", element: <CodeWorkspace /> },
        ],
      },
      // Old routes: Modules is now a tab of Code and the plan lives inside each module.
      { path: "modules", element: <ModulesRedirect /> },
      { path: "modules/:moduleId", element: <ModulesRedirect /> },
      { path: "plan", element: <PlanRedirect /> },
      { path: "ship", element: <Ship /> },
      { path: "verifier", element: <Verifier /> },
      { path: "tracking", element: <Tracking /> },
      { path: "models", element: <Models /> },
      { path: "settings", element: <Settings /> },
    ],
  },
]);

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <RouterProvider router={router} />
  </StrictMode>,
);
