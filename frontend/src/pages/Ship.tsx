// Ship: publicar.
import { Button, Card, PageHeader, Pending } from "../components/ui";

export function Ship() {
  return (
    <>
      <PageHeader title="Ship" description="Publica la aplicación." />
      <Card actions={<Button disabled title="Disponible en la fase 5 (myfactory-ship)">Publish</Button>}>
        <Pending phase="Fase 5">
          myfactory-ship creará la infraestructura con Docker Compose, NGINX y GitHub Actions, y desplegará en AWS.
        </Pending>
      </Card>
    </>
  );
}
