package main

import (
	"fmt"
	"net/http"
)

type Server struct {
	addr string
}

type Handler interface {
	ServeHTTP(w http.ResponseWriter, r *http.Request)
}

func main() {
	s := Server{addr: ":8080"}
	fmt.Println(s.addr)
}

func (s *Server) Start() error {
	return http.ListenAndServe(s.addr, nil)
}
