import * as React from "react";
import Menu, { Item as Row } from "./menu";
import * as ui from "./menu";

function Child() {
  return null;
}

class Panel extends React.Component {
  render() {
    return null;
  }
}

export function LocalComponent() {
  return <Child />;
}

export function DefaultImport() {
  return <Menu>text</Menu>;
}

export function NamedImport() {
  return <Row />;
}

export function MemberComponent() {
  return <ui.Item />;
}

export function ClassComponent() {
  return <Panel />;
}

export function HostElement() {
  return <section />;
}

export function PropertyComponent({ Child }: { Child: () => null }) {
  return <Child />;
}

export function section() {
  return null;
}
